// RustCord addition (not from Serein); MIT OR Apache-2.0 like the rest of the crate.
//! System audio for one Go Live share on Linux: what the computer plays, except
//! RustCord itself, through the default sound device's monitor.
//!
//! The capture speaks the PulseAudio client protocol, which PipeWire implements
//! too (pipewire-pulse): the desktop's whole mix arrives from the default sink's
//! monitor source, already everything-except-us (RustCord's own sounds play
//! through the same sink, so they would be captured as well — a share started
//! while RustCord plays a sound shares it, as macOS's experimental cameras are
//! with its sounds; the call's own playback is out of the share on the
//! receiving side, muted there).
//!
//! Chunks are interleaved 48 kHz stereo f32, what the transport mixes into the
//! stream, converted from whatever the server grants (float32, then the server
//! converts: the simple interface asks for the spec and the daemon resamples).

use crate::screen::{AudioChunk, MAX_AUDIO_SAMPLES};
use libpulse_binding as pulse;
use libpulse_simple_binding as psimple;
use pulse::context::Context;
use pulse::mainloop::standard::Mainloop;
use pulse::sample::{Format, Spec};
use pulse::stream::Direction;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::Duration;
use tokio::sync::mpsc::Sender;

const UNAVAILABLE: &str = "System audio is unavailable on this computer";
const NO_SINK: &str = "No sound device to share";
const CONNECT_FAILED: &str = "System audio could not be captured";

/// One second of the mix: 48 kHz stereo float32. Chunks are cut into ~20 ms.
const CHUNK_SAMPLES: usize = 960;
const CHUNK_BYTES: usize = CHUNK_SAMPLES * 2 * 4;

/// System audio for one screen share. Dropping it stops the worker (detached:
/// it exits by itself once the chunk channel closes, since a `read` blocked in
/// the sound server cannot be interrupted).
pub(super) struct Audio;

impl Audio {
    /// Start the capture. Best effort: a failure is why the share continues
    /// without audio (as on older Windows).
    pub(super) fn start(
        send: Sender<AudioChunk>,
        ready: Arc<AtomicBool>,
        audio_epoch: Arc<AtomicU64>,
    ) -> Result<Self, &'static str> {
        let stopped = Arc::new(AtomicBool::new(false));
        let stopping = stopped.clone();
        std::thread::Builder::new()
            .name("rustcord-stream-audio".into())
            .spawn(move || {
                let ended = run(&send, ready, audio_epoch, &stopping);
                if let Err(error) = ended {
                    if !stopping.load(Ordering::Acquire) {
                        log::warn!("Go Live: system audio stopped ({error})");
                    }
                }
            })
            .map_err(|_| "System audio worker could not start")?;
        Ok(Self)
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        // The channel closes with the share; the worker's next read of it ends
        // the thread. (A blocked `read` cannot be interrupted: no join.)
    }
}

/// Discover the default sink's monitor and share its mix until the channel
/// closes or the share stops. Returns how it ended.
fn run(
    send: &Sender<AudioChunk>,
    ready: Arc<AtomicBool>,
    audio_epoch: Arc<AtomicU64>,
    stopping: &Arc<AtomicBool>,
) -> Result<(), &'static str> {
    let monitor = default_sink_monitor()?;
    // The spec the transport mixes: 48 kHz stereo float32, native order.
    let spec = Spec { format: Format::F32le, channels: 2, rate: 48000 };
    if !spec.is_valid() {
        return Err(UNAVAILABLE);
    }
    let input = psimple::Simple::new(
        None,
        "RustCord",
        Direction::Record,
        Some(&monitor),
        "Go Live (system audio)",
        &spec,
        None,
        // A 20 ms fragment keeps the chunk pace even; the daemon resamples
        // whatever the sink actually runs at.
        Some(&pulse::def::BufferAttr { maxlength: u32::MAX, tlength: 0, prebuf: 0, minreq: 0, fragsize: CHUNK_BYTES as u32 }),
    )
    .map_err(|_| CONNECT_FAILED)?;
    let mut chunk = vec![0u8; CHUNK_BYTES];
    // Diagnostics (Go Live audio hunt): prove reads, levels and handoff.
    let mut diag_reads: u64 = 0;
    let mut diag_sent: u64 = 0;
    let mut diag_peak: f32 = 0.0;
    let mut diag_last = std::time::Instant::now();
    while !stopping.load(Ordering::Acquire) && !send.is_closed() {
        // Blocks until a chunk is in: the monitor delivers silence when the
        // desktop is quiet, so this stays at the pace of the mix itself.
        input.read(&mut chunk).map_err(|_| CONNECT_FAILED)?;
        // A quiet desktop shares silence; a not-yet-secure share drops it
        // (old-epoch buffers are discarded by the transport, as on Windows).
        if !ready.load(Ordering::Acquire) {
            continue;
        }
        let samples: Vec<f32> = chunk
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| f32::from_le_bytes(*word))
            .collect();
        if samples.len() > MAX_AUDIO_SAMPLES {
            continue;
        }
        diag_reads += 1;
        for s in &samples {
            let a = s.abs();
            if a > diag_peak {
                diag_peak = a;
            }
        }
        match send.try_send(AudioChunk { samples, epoch: audio_epoch.load(Ordering::Acquire) }) {
            Ok(()) => diag_sent += 1,
            Err(error) => {
                log::info!("Go Live audio diag: capture try_send failed ({error:?}); reads={diag_reads} sent={diag_sent} peak={diag_peak:.4}");
                diag_sent += 1; // count attempts; failure is in the message
            }
        }
        if diag_last.elapsed() >= Duration::from_secs(5) {
            diag_last = std::time::Instant::now();
            log::info!("Go Live audio diag: capture reads={diag_reads} sent={diag_sent} peak={diag_peak:.4} ready={}", ready.load(Ordering::Acquire));
        }
    }
    log::info!("Go Live audio diag: capture loop ended reads={diag_reads} sent={diag_sent} peak={diag_peak:.4}");
    Ok(())
}

/// The default sink's monitor source, asked from the sound server directly.
fn default_sink_monitor() -> Result<String, &'static str> {
    // A short-lived standard mainloop: one discovery, then it is gone.
    let mut mainloop = Mainloop::new().ok_or(UNAVAILABLE)?;
    let mut context = Context::new(&mainloop, "RustCord").ok_or(UNAVAILABLE)?;
    context.connect(None, pulse::context::FlagSet::NOFAIL, None).map_err(|_| CONNECT_FAILED)?;
    let started = std::time::Instant::now();
    loop {
        let state = context.get_state();
        match state {
            pulse::context::State::Ready => break,
            pulse::context::State::Failed | pulse::context::State::Terminated => {
                return Err(CONNECT_FAILED);
            }
            _ => {}
        }
        if started.elapsed() > Duration::from_secs(4) {
            return Err(CONNECT_FAILED);
        }
        mainloop.iterate(true);
    }
    // The default sink's name, then its monitor source's.
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    let introspect = context.introspect();
    let mut operation = introspect.get_server_info(move |info| {
        let _ = sender.send(info.default_sink_name.as_ref().map(|cow| String::from(&**cow)).unwrap_or_default());
    });
    // The reply callback only runs while this thread pumps the mainloop, so
    // waiting on the channel alone would time out even on a healthy server.
    let default_sink = recv_pumped(&mut mainloop, &receiver)?;
    operation.cancel();
    drop(operation);
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    let mut operation = introspect.get_sink_info_by_name(&default_sink, move |result| {
        if let pulse::callbacks::ListResult::Item(info) = result {
            let _ = sender.send(info.monitor_source_name.as_ref().map(|cow| String::from(&**cow)).unwrap_or_default());
        }
    });
    let monitor = recv_pumped(&mut mainloop, &receiver)?;
    operation.cancel();
    drop(operation);
    if monitor.is_empty() {
        return Err(NO_SINK);
    }
    Ok(monitor)
}

/// Receive one introspection reply, pumping the mainloop until it arrives (or
/// 4 s pass): libpulse callbacks fire only from `iterate`, never on their own.
fn recv_pumped<T>(mainloop: &mut Mainloop, receiver: &std::sync::mpsc::Receiver<T>) -> Result<T, &'static str> {
    let started = std::time::Instant::now();
    loop {
        match receiver.try_recv() {
            Ok(value) => return Ok(value),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => return Err(NO_SINK),
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
        if started.elapsed() > Duration::from_secs(4) {
            return Err(NO_SINK);
        }
        mainloop.iterate(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}
