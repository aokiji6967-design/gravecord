//! Discord's inline video player, natively: video attachments and embeds that
//! carry a real video file (`embed.video.proxy_url`). Windows' Media
//! Foundation reads the video straight from its address (streaming it, with
//! range requests for seeking), so playback starts without waiting for a
//! download and the file is never held in RustCord's memory. The picture is
//! decoded at real speed on one thread, the sound on another as the audio
//! output asks for it, and kept in step with the picture by its timestamps;
//! play / pause, seeking, mute and a window-filling mode are driven from the
//! chat.
//!
//! On Linux GStreamer plays the part of Media Foundation: one pipeline
//! streams the same address and decodes both tracks, and its sinks wait on
//! the pipeline clock, so frames arrive at their playing time and the sound
//! queue is fed exactly as Windows feeds it (see `gstreamer_backend`).
//!
//! One video plays at a time, like Discord.

use crate::audio::AudioPlayer;
use eframe::egui::{self, ColorImage};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Largest frame kept (bigger videos are scaled down while decoding).
const MAX_W: usize = 1280;
const MAX_H: usize = 720;
/// Decoded sound waiting to be played: this many blocks at most (~0.5 s).
const AUDIO_QUEUE: usize = 24;
/// How far the sound may be from the picture (seconds) before it is put back in step.
const SYNC_SLACK: f64 = 0.15;

/// A block of decoded sound: (seek generation, where it starts in the video in seconds, samples).
type Block = (u64, f64, Vec<f32>);

#[derive(Default)]
struct Shared {
    /// Newest frame not yet shown.
    frame: Option<ColorImage>,
    position: f64,
    duration: Option<f64>,
    loading: bool,
    finished: bool,
    /// A first frame has been shown (the sound may start).
    started: bool,
    error: Option<String>,
    /// The sound, once its format is known: (channels, rate, blocks).
    audio: Option<(u16, u32, Receiver<Block>)>,
}

#[derive(Default)]
struct Ctl {
    stop: AtomicBool,
    paused: AtomicBool,
    /// Position (seconds) the picture should jump to.
    seek: Mutex<Option<f64>>,
    /// Bumped on every seek: sound decoded for an older position is dropped.
    audio_gen: AtomicU64,
    /// Where the sound should resume: (seconds, generation). Set when the
    /// picture has caught up with a seek, so the two restart together.
    audio_seek: Mutex<Option<(f64, u64)>>,
    /// The picture's clock while it runs: at this instant it was at this
    /// position (seconds). The sound keeps itself in step with it. `None`
    /// while the picture isn't running (loading, paused, seeking, finished).
    clock: Mutex<Option<(Instant, f64)>>,
}

impl Ctl {
    /// Where the picture is now (seconds), while it is running.
    fn picture_now(&self) -> Option<f64> {
        let (at, secs) = (*self.clock.lock().ok()?)?;
        Some(secs + at.elapsed().as_secs_f64())
    }

    fn set_clock(&self, clock: Option<(Instant, f64)>) {
        if let Ok(mut c) = self.clock.lock() {
            *c = clock;
        }
    }
}

pub struct VideoState {
    pub playing: bool,
    pub loading: bool,
    pub position: f64,
    pub duration: Option<f64>,
    pub error: Option<String>,
}

pub struct VideoPlayer {
    pub url: String,
    shared: Arc<Mutex<Shared>>,
    ctl: Arc<Ctl>,
    pub texture: Option<egui::TextureHandle>,
    sink: Option<rodio::Player>,
    audio_started: bool,
    pub muted: bool,
    /// Fill the window (Discord's full-screen button).
    pub fullscreen: bool,
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        self.ctl.stop.store(true, Ordering::Relaxed);
        if let Some(s) = self.sink.take() {
            s.stop();
        }
    }
}

fn fit(frame: &crate::video::FrameRows) -> ColorImage {
    crate::video::fit_within(frame, MAX_W, MAX_H)
}

/// What to do with the next block of sound.
#[derive(Debug, PartialEq)]
enum Step {
    /// In step: play it.
    Play,
    /// The picture is this far (seconds) past the block's start: play only what comes after.
    Skip(f64),
    /// The block is ahead of the picture: silence until its time.
    Wait,
}

/// `behind`: how far the picture is past the block's start (seconds; negative: the block is still to come).
/// Within [`SYNC_SLACK`] the sound simply plays on. Further off, it is put back in step exactly, and
/// `exact` says such a correction is under way (or the sound is just starting): then any gap is closed.
fn step(behind: f64, exact: bool) -> Step {
    let slack = if exact { 0.0 } else { SYNC_SLACK };
    if behind > slack {
        Step::Skip(behind)
    } else if behind < -slack {
        Step::Wait
    } else {
        Step::Play
    }
}

/// The video's sound as an audio source: blocks arrive from the decoding
/// thread; silence while none is ready (never blocking the audio output),
/// and blocks decoded before the latest seek are skipped. It also keeps the
/// sound in step with the picture: what the picture has already passed is
/// cut, and a block that is ahead of it waits for its time.
struct StreamSource {
    rx: Receiver<Block>,
    ctl: Arc<Ctl>,
    current: std::vec::IntoIter<f32>,
    channels: rodio::ChannelCount,
    rate: rodio::SampleRate,
    /// A block that is ahead of the picture, kept until its time.
    held: Option<Block>,
    /// The sound is being put back in step exactly (see [`step`]).
    exact: bool,
    /// The generation of the sound playing.
    gen: u64,
}

impl StreamSource {
    /// A moment of silence, in whole frames so the channels stay in step.
    fn silence(&self) -> std::vec::IntoIter<f32> {
        vec![0.0; self.channels.get() as usize * 256].into_iter()
    }
}

impl Iterator for StreamSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        loop {
            if let Some(s) = self.current.next() {
                return Some(s);
            }
            let (gen, at, mut block) = match self.held.take() {
                Some(b) => b,
                None => match self.rx.try_recv() {
                    Ok(b) => b,
                    // Nothing decoded yet: a moment of silence.
                    Err(TryRecvError::Empty) => {
                        self.current = self.silence();
                        continue;
                    }
                    Err(TryRecvError::Disconnected) => return None,
                },
            };
            if gen != self.ctl.audio_gen.load(Ordering::Relaxed) {
                continue;
            }
            // The sound restarts (a seek): line it up exactly.
            if gen != self.gen {
                self.gen = gen;
                self.exact = true;
            }
            // (No clock: the picture isn't running, the sound plays as it comes.)
            match self.ctl.picture_now().map_or(Step::Play, |now| step(now - at, self.exact)) {
                Step::Play => {}
                Step::Skip(secs) => {
                    let frames = (secs * self.rate.get() as f64) as usize;
                    block.drain(..frames.saturating_mul(self.channels.get() as usize).min(block.len()));
                }
                Step::Wait => {
                    self.exact = true;
                    self.held = Some((gen, at, block));
                    self.current = self.silence();
                    continue;
                }
            }
            // A block cut whole: the next ones are cut too, until one reaches the picture.
            self.exact = block.is_empty();
            self.current = block.into_iter();
        }
    }
}

impl rodio::Source for StreamSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> rodio::ChannelCount {
        self.channels
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        self.rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

impl VideoPlayer {
    /// Start playing `url`.
    pub fn start(ctx: &egui::Context, url: String, muted: bool) -> Self {
        let shared = Arc::new(Mutex::new(Shared { loading: true, ..Default::default() }));
        let ctl = Arc::new(Ctl::default());
        let (sh, c, ctx2, u) = (shared.clone(), ctl.clone(), ctx.clone(), url.clone());
        let _ = std::thread::Builder::new().name("rustcord-video".into()).spawn(move || {
            if let Err(e) = run(&u, &sh, &c, &ctx2) {
                if let Ok(mut s) = sh.lock() {
                    s.error = Some(e);
                    s.loading = false;
                }
                ctx2.request_repaint();
            }
        });
        Self { url, shared, ctl, texture: None, sink: None, audio_started: false, muted, fullscreen: false }
    }

    pub fn state(&self) -> VideoState {
        let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        VideoState {
            playing: !self.ctl.paused.load(Ordering::Relaxed) && !s.finished && s.error.is_none(),
            loading: s.loading,
            position: s.position,
            duration: s.duration,
            error: s.error.clone(),
        }
    }

    /// Once a frame: show the newest picture and keep the sound in step.
    pub fn pump(&mut self, ctx: &egui::Context, audio: &mut AudioPlayer) {
        let (frame, sound, started, finished) = {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            (s.frame.take(), s.audio.take(), s.started, s.finished)
        };
        if let Some(img) = frame {
            match &mut self.texture {
                Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                None => self.texture = Some(ctx.load_texture("rustcord-video", img, egui::TextureOptions::LINEAR)),
            }
        }
        if let Some((channels, rate, rx)) = sound {
            if let (Some(channels), Some(rate)) = (std::num::NonZero::new(channels), std::num::NonZero::new(rate)) {
                let source = StreamSource { rx, ctl: self.ctl.clone(), current: Vec::new().into_iter(), channels, rate, held: None, exact: true, gen: 0 };
                match audio.open_source_sink(source) {
                    Ok(sink) => {
                        sink.set_volume(if self.muted { 0.0 } else { 1.0 });
                        self.sink = Some(sink);
                        self.audio_started = false;
                    }
                    // No output device: picture only.
                    Err(e) => log::debug!("video: no audio for {}: {e}", crate::net_images::log_url(&self.url)),
                }
            }
        }
        if let Some(sink) = &self.sink {
            let paused = self.ctl.paused.load(Ordering::Relaxed);
            if started && !self.audio_started && !paused {
                self.audio_started = true;
                sink.play();
            }
            // follow the videos state every frame, not just on the edges
            // otherwise a replay/seek after the end gets repaused by the stale finished flag and never resumes
            if self.audio_started {
                let want_paused = paused || finished;
                if want_paused != sink.is_paused() {
                    if want_paused {
                        sink.pause();
                    } else {
                        sink.play();
                    }
                }
            }
        }
    }

    /// Play / pause (a finished video starts over).
    pub fn toggle(&mut self) {
        let finished = self.shared.lock().map(|s| s.finished).unwrap_or(false);
        if finished {
            // clear it now so pump() doesnt repause the sound in the gap before the video thread notices the seek
            if let Ok(mut s) = self.shared.lock() {
                s.finished = false;
            }
            self.seek_to(0.0);
            self.ctl.paused.store(false, Ordering::Relaxed);
            if let Some(s) = &self.sink {
                s.play();
            }
            return;
        }
        let paused = !self.ctl.paused.load(Ordering::Relaxed);
        self.ctl.paused.store(paused, Ordering::Relaxed);
        // The picture's clock stops with it (a new one starts at the next
        // frame shown).
        if paused {
            self.ctl.set_clock(None);
        }
        if let Some(s) = self.sink.as_ref().filter(|_| self.audio_started) {
            if paused {
                s.pause();
            } else {
                s.play();
            }
        }
    }

    /// Jump to `fraction` (0–1) of the video.
    pub fn seek(&mut self, fraction: f32) {
        let Some(d) = self.shared.lock().ok().and_then(|s| s.duration) else { return };
        self.seek_to(d * fraction.clamp(0.0, 1.0) as f64);
    }

    fn seek_to(&mut self, secs: f64) {
        // The sound falls silent now and resumes when the picture gets there.
        self.ctl.audio_gen.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut s) = self.ctl.seek.lock() {
            *s = Some(secs);
        }
        if let Ok(mut s) = self.shared.lock() {
            s.position = secs;
        }
    }

    pub fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        if let Some(s) = &self.sink {
            s.set_volume(if self.muted { 0.0 } else { 1.0 });
        }
    }
}

/// Where downloaded copies go when a video can't be streamed.
fn temp_dir() -> Option<std::path::PathBuf> {
    Some(crate::paths::cache_dir()?.join("video-tmp"))
}

/// Remove leftover downloaded copies (at start, and before a new one).
pub fn clear_temp() {
    if let Some(dir) = temp_dir() {
        crate::cache::remove_tree(&dir);
    }
}

/// A downloaded copy stops here (Discord's biggest uploads are 500 MB).
const MAX_VIDEO_DOWNLOAD: u64 = 1024 * 1024 * 1024;

/// The temporary copy's extension: the link's, when it is a video format
/// Windows plays (it picks the reader by it), else mp4. Never anything else.
fn video_extension(url: &str) -> &'static str {
    let ext = url.split(['?', '#']).next().and_then(|p| p.rsplit('.').next()).unwrap_or_default().to_ascii_lowercase();
    ["mp4", "m4v", "mov", "webm", "mkv", "avi"].into_iter().find(|e| *e == ext).unwrap_or("mp4")
}

/// Download `url` to a temporary file, in pieces (never whole in memory).
fn download_to_file(url: &str, stop: &AtomicBool) -> Result<String, String> {
    use std::io::Write;
    let dir = temp_dir().ok_or("no cache folder")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{:016x}.{}", rand::random::<u64>(), video_extension(url)));
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    // (Errors without the address: attachment links are signed.)
    rt.block_on(async {
        let mut r = reqwest::get(url).await.and_then(|r| r.error_for_status()).map_err(|e| e.without_url().to_string())?;
        let mut file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
        let mut written = 0u64;
        while let Some(piece) = r.chunk().await.map_err(|e| e.without_url().to_string())? {
            if stop.load(Ordering::Relaxed) {
                return Err("stopped".to_string());
            }
            written += piece.len() as u64;
            if written > MAX_VIDEO_DOWNLOAD {
                return Err("the video is too big to download".to_string());
            }
            file.write_all(&piece).map_err(|e| e.to_string())?;
        }
        Ok(())
    })?;
    Ok(path.to_string_lossy().into_owned())
}

fn run(url: &str, shared: &Arc<Mutex<Shared>>, ctl: &Arc<Ctl>, ctx: &egui::Context) -> Result<(), String> {
    // Stream it; if Windows can't open the address itself, fall back to a
    // downloaded copy on disk.
    let mut source = url.to_string();
    let mut audio_running = false;
    loop {
        if !audio_running {
            audio_running = true;
            spawn_audio(source.clone(), shared.clone(), ctl.clone());
        }
        match play_once(&source, shared, ctl, ctx) {
            Ok(()) => {}
            Err(e) => {
                let never_started = shared.lock().map(|s| !s.started).unwrap_or(false);
                if never_started && source == url && !ctl.stop.load(Ordering::Relaxed) {
                    log::info!("video: couldn't stream ({e}); downloading it instead");
                    clear_temp();
                    source = download_to_file(url, &ctl.stop).map_err(|e| crate::i18n::trf("Couldn't load the video: {e}", &[("e", &e)]))?;
                    audio_running = false;
                    continue;
                }
                return Err(crate::i18n::trf("Couldn't play the video: {e}", &[("e", &e)]));
            }
        }
        if ctl.stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        // The end: wait for a replay (a seek).
        if let Ok(mut s) = shared.lock() {
            s.finished = true;
            s.loading = false;
        }
        ctl.set_clock(None);
        ctx.request_repaint();
        loop {
            if ctl.stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            if ctl.seek.lock().map(|s| s.is_some()).unwrap_or(false) {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        if let Ok(mut s) = shared.lock() {
            s.finished = false;
        }
    }
}

/// The sound thread: decodes blocks into a small queue the audio output
/// drains; a full queue (paused, or simply ahead) makes it wait.
#[cfg(windows)]
fn spawn_audio(source: String, shared: Arc<Mutex<Shared>>, ctl: Arc<Ctl>) {
    let _ = std::thread::Builder::new().name("rustcord-video-audio".into()).spawn(move || {
        let (tx, rx) = sync_channel::<Block>(AUDIO_QUEUE);
        let mut rx = Some(rx);
        let gen = std::cell::Cell::new(ctl.audio_gen.load(Ordering::Relaxed));
        let stopped = || ctl.stop.load(Ordering::Relaxed);
        let mut seek = || {
            let (secs, g) = ctl.audio_seek.lock().ok()?.take()?;
            gen.set(g);
            Some((secs * 10_000_000.0) as i64)
        };
        let mut on_format = |channels: u16, rate: u32| {
            if let (Some(rx), Ok(mut s)) = (rx.take(), shared.lock()) {
                s.audio = Some((channels, rate, rx));
            }
        };
        let send = |tx: &SyncSender<Block>, mut block: Block| -> bool {
            // Wait for room without blocking for good (stop / seek stay prompt).
            loop {
                if stopped() {
                    return false;
                }
                match tx.try_send(block) {
                    Ok(()) => return true,
                    Err(std::sync::mpsc::TrySendError::Full(b)) => {
                        // A seek is waiting: this block is stale anyway.
                        if ctl.audio_seek.lock().map(|s| s.is_some()).unwrap_or(false) {
                            return true;
                        }
                        block = b;
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(std::sync::mpsc::TrySendError::Disconnected(_)) => return false,
                }
            }
        };
        let mut on_chunk = |ts: i64, pcm: Vec<f32>| {
            if stopped() {
                return false;
            }
            if pcm.is_empty() {
                return true;
            }
            send(&tx, (gen.get(), ts as f64 / 10_000_000.0, pcm))
        };
        if let Err(e) = crate::video::mp4_audio_stream(crate::video::MediaSrc::Url(&source), &mut seek, &mut on_format, &mut on_chunk) {
            log::warn!("video: no sound ({e})");
        }
    });
}

/// The sound has no thread of its own on Linux: the pipeline `play_once`
/// builds decodes both tracks, and its audio sink feeds the very queue
/// Windows' thread feeds, in step with the same clock. What is worth doing
/// ahead of that is loading GStreamer itself, off the UI thread.
#[cfg(target_os = "linux")]
fn spawn_audio(_: String, _: Arc<Mutex<Shared>>, _: Arc<Ctl>) {
    if let Err(e) = gstreamer_backend::init() {
        log::warn!("video: {e}");
    }
}

#[cfg(all(not(windows), not(target_os = "linux")))]
fn spawn_audio(_: String, _: Arc<Mutex<Shared>>, _: Arc<Ctl>) {}

/// Decode from the start (or the pending seek) to the end, at real speed.
#[cfg(windows)]
fn play_once(source: &str, shared: &Arc<Mutex<Shared>>, ctl: &Arc<Ctl>, ctx: &egui::Context) -> Result<(), String> {
    use std::cell::Cell;
    // (wall clock, video time) that frames are paced against.
    let clock: Cell<Option<(Instant, f64)>> = Cell::new(None);
    // After a seek: frames before this are decoded but not shown, and the
    // sound restarts at the first one that is.
    let skip_until = Cell::new(0.0f64);
    let sync_audio = Cell::new(false);
    let stopped = || ctl.stop.load(Ordering::Relaxed);
    let seek_pending = || ctl.seek.lock().map(|s| s.is_some()).unwrap_or(false);
    let mut seek = || {
        let s = ctl.seek.lock().ok()?.take()?;
        clock.set(None);
        ctl.set_clock(None);
        skip_until.set(s);
        sync_audio.set(true);
        Some((s * 10_000_000.0) as i64)
    };
    let mut on_duration = |d: i64| {
        if let Ok(mut s) = shared.lock() {
            s.duration = Some(d as f64 / 10_000_000.0);
        }
    };
    let mut on_frame = |ts: i64, img: ColorImage| {
        if stopped() {
            return false;
        }
        let secs = ts as f64 / 10_000_000.0;
        if secs + 0.02 < skip_until.get() {
            return true;
        }
        if sync_audio.replace(false) {
            if let Ok(mut a) = ctl.audio_seek.lock() {
                *a = Some((secs, ctl.audio_gen.load(Ordering::Relaxed)));
            }
        }
        let (t0, s0) = match clock.get() {
            Some(c) => c,
            None => {
                let c = (Instant::now(), secs);
                clock.set(Some(c));
                c
            }
        };
        // Wait for this frame's time (in short naps, so stop / seek are prompt).
        let due = Duration::from_secs_f64((secs - s0).max(0.0));
        while t0.elapsed() < due {
            if stopped() {
                return false;
            }
            if seek_pending() {
                return true;
            }
            std::thread::sleep((due - t0.elapsed().min(due)).min(Duration::from_millis(15)));
        }
        // The sound follows this clock (not while paused: it is paused too).
        if let Ok(mut c) = ctl.clock.lock() {
            *c = (!ctl.paused.load(Ordering::Relaxed)).then_some((t0, s0));
        }
        if let Ok(mut s) = shared.lock() {
            s.loading = false;
            s.started = true;
            s.frame = Some(img);
            s.position = secs;
        }
        ctx.request_repaint();
        // Paused: hold this frame.
        if ctl.paused.load(Ordering::Relaxed) {
            while ctl.paused.load(Ordering::Relaxed) && !stopped() && !seek_pending() {
                std::thread::sleep(Duration::from_millis(20));
            }
            clock.set(None);
        }
        !stopped()
    };
    crate::video::mp4_frames_ctl(crate::video::MediaSrc::Url(source), &fit, &mut seek, &mut on_duration, &mut on_frame)
}

/// Decode from the start (or the pending seek) to the end, at real speed.
#[cfg(target_os = "linux")]
fn play_once(source: &str, shared: &Arc<Mutex<Shared>>, ctl: &Arc<Ctl>, ctx: &egui::Context) -> Result<(), String> {
    gstreamer_backend::play_once(source, shared, ctl, ctx)
}

#[cfg(all(not(windows), not(target_os = "linux")))]
fn play_once(_: &str, _: &Arc<Mutex<Shared>>, _: &Arc<Ctl>, _: &egui::Context) -> Result<(), String> {
    Err(crate::i18n::tr("Videos play on Windows only for now.").into())
}

/// The Linux video backend: one GStreamer pipeline per play, decoding and
/// pacing both branches against its own clock.
///
/// `uridecodebin` streams the address (its http sources do the range
/// requests a seek needs) and plugs a decoder for each track it finds.
/// The picture comes out as `BGRA` frames and the sound as interleaved
/// `F32` blocks; both go to appsinks with `sync=true`, which holds every
/// buffer until the pipeline clock reaches its timestamp (the equivalent
/// of the clock cell Windows paces frames by). The frame callback stores a
/// swizzled `ColorImage` and a fresh (wall, video) clock into `Shared`
/// and `Ctl` just as Windows' `on_frame` does, and the audio callback
/// feeds blocks to the same `Shared.audio` queue Windows' `on_format` /
/// `on_chunk` pair fills, so the audio output, the seek generations and
/// the progress bar all work unchanged.
///
/// Stop, pause and seek are read from `Ctl` by this thread, which owns the
/// pipeline; a `Drop` guard drives it to NULL on every exit path, joining
/// the streaming threads, so nothing outlives a stopped video.
#[cfg(target_os = "linux")]
mod gstreamer_backend {
    use super::{Block, Ctl, Shared, AUDIO_QUEUE, MAX_H, MAX_W};
    use eframe::egui::{self, ColorImage};
    use gstreamer as gst;
    use gstreamer::prelude::*;
    use gstreamer_app as gst_app;
    use gstreamer_video as gst_video;
    use std::sync::mpsc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// How long the pipeline waits between looks at stop / pause / seek
    /// and the bus (the frame clock does the waiting between frames).
    const POLL: f64 = 0.03;
    /// How long a stream may take to show its first frame before the
    /// address is given up on (a slow typefind falls back to a download).
    const START_TIMEOUT: Duration = Duration::from_secs(20);

    /// Load GStreamer (a second call costs nothing; the library itself
    /// ignores a repeated init). Errors are technical text: `run` wraps
    /// them translated.
    pub fn init() -> Result<(), String> {
        gst::init().map_err(|e| format!("couldn't initialize GStreamer: {}", e.message()))
    }

    /// The link's address, or a downloaded copy's path (`run`'s fallback),
    /// as the URI `uridecodebin` wants.
    fn to_uri(source: &str) -> Result<String, String> {
        if source.contains("://") {
            return Ok(source.to_string());
        }
        url::Url::from_file_path(source)
            .map(|u| u.to_string())
            .map_err(|_| "not a playable address or file".to_string())
    }

    fn make_element(factory: &str) -> Result<gst::Element, String> {
        gst::ElementFactory::make(factory)
            .build()
            .map_err(|_| format!("no {factory} (is gst-plugins-base installed?)"))
    }

    /// An appsink handing its samples to `callbacks` as they come due:
    /// synced to the pipeline clock, never dropping, a few buffers deep
    /// so a late pick-up by the app never stalls the decoder.
    fn make_app_sink(max_buffers: u32, callbacks: gst_app::AppSinkCallbacks) -> Result<gst_app::AppSink, String> {
        let sink = make_element("appsink")?
            .downcast::<gst_app::AppSink>()
            .map_err(|_| "no appsink (is gst-plugins-base installed?)")?;
        sink.set_max_buffers(max_buffers);
        sink.set_drop(false);
        sink.set_sync(true);
        sink.set_callbacks(callbacks);
        Ok(sink)
    }

    /// Interleaved native-endian floats, from an `F32LE` / `F32BE`
    /// buffer's bytes (the map's memory can't be assumed aligned, so no
    /// casting).
    fn as_f32(bytes: &[u8]) -> Vec<f32> {
        let mut out = Vec::with_capacity(bytes.len() / 4);
        for c in bytes.chunks_exact(4) {
            let Ok(b) = <[u8; 4]>::try_from(c) else { continue };
            out.push(f32::from_ne_bytes(b));
        }
        out
    }

    /// One BGRA frame from videoconvert, as the same picture the Windows
    /// decoder hands over: red and blue swapped, shrunk past the player's
    /// size, nothing copied twice.
    fn frame_image(info: &gst_video::VideoInfo, bytes: &[u8]) -> Option<ColorImage> {
        let (w, h) = (info.width() as usize, info.height() as usize);
        let row = w.checked_mul(4)?;
        let stride = info.stride().first().copied().unwrap_or(row as i32).max(0) as usize;
        if w == 0 || h == 0 || bytes.len() < (h - 1) * stride + row {
            return None;
        }
        let mut px = vec![0u8; row * h];
        for y in 0..h {
            let d = &mut px[y * row..(y + 1) * row];
            d.copy_from_slice(&bytes[y * stride..y * stride + row]);
            for p in d.chunks_exact_mut(4) {
                p.swap(0, 2);
            }
        }
        Some(crate::video::scale_within(w, h, px, MAX_W, MAX_H))
    }

    /// Lets go of the pipeline for good: the sink callbacks wait on
    /// `leaving` before sleeping for a full sound queue, and the state
    /// change to NULL joins their streaming threads and closes the stream.
    /// Dropped on every way out of `play_once`, so a stopped video leaves
    /// nothing behind: no thread, no socket, no decoder.
    struct PipelineGuard<'a> {
        pipeline: &'a gst::Pipeline,
        leaving: &'a AtomicBool,
    }

    impl Drop for PipelineGuard<'_> {
        fn drop(&mut self) {
            self.leaving.store(true, Ordering::Relaxed);
            let _ = self.pipeline.set_state(gst::State::Null);
        }
    }

    /// Decode from the start (or the pending seek) to the end, at real
    /// speed, mirroring the shape of the Windows `play_once`: same `Ctl`
    /// controls, same `Shared` state, same results.
    pub fn play_once(source: &str, shared: &Arc<Mutex<Shared>>, ctl: &Arc<Ctl>, ctx: &egui::Context) -> Result<(), String> {
        init()?;
        let uri = to_uri(source)?;
        // Set on the way out: callbacks sleeping on a full queue must let go.
        let leaving = Arc::new(AtomicBool::new(false));
        // Frames with an earlier pts than this are decoded but not shown
        // (the first ones past a seek's keyframe), as on Windows.
        let skip_until = Arc::new(AtomicU64::new(0.0f64.to_bits()));
        // The first frame shown after a seek tells the sound its position
        // through `Ctl.audio_seek`, as Windows' `sync_audio` does.
        let resync = Arc::new(AtomicBool::new(false));
        // The sound queue, the one the audio output drains.
        let (tx, rx) = mpsc::sync_channel::<Block>(AUDIO_QUEUE);
        let tx = Arc::new(Mutex::new(Some(tx)));
        // The video sink's own end of stream, not the bus's: the pipeline
        // has two branches, and either of them could end first.
        let (eos_tx, eos_rx) = mpsc::channel::<()>();

        let decoder = gst::ElementFactory::make("uridecodebin")
            .property("uri", uri.as_str())
            .build()
            .map_err(|_| "no uridecodebin (is gst-plugins-base installed?)")?;
        let vconv = make_element("videoconvert")?;
        let vfilter = {
            let caps = gst_video::VideoCapsBuilder::new().format(gst_video::VideoFormat::Bgra).build();
            gst::ElementFactory::make("capsfilter")
                .property("caps", &caps)
                .build()
                .map_err(|_| "couldn't build the picture filter")?
        };
        let aconv = make_element("audioconvert")?;
        let afilter = {
            // The format name has to carry the byte order (`F32LE` /
            // `F32BE`, the same order `as_f32` reads): GStreamer has no
            // bare `F32`, so a filter asking for one never links and the
            // pipeline was reported as unassemblable whenever the file
            // had a sound track.
            let format = if cfg!(target_endian = "little") { "F32LE" } else { "F32BE" };
            let caps = gst::Caps::builder("audio/x-raw")
                .field("format", format)
                .field("layout", "interleaved")
                .build();
            gst::ElementFactory::make("capsfilter")
                .property("caps", &caps)
                .build()
                .map_err(|_| "couldn't build the sound filter")?
        };

        // The picture: exactly the fields the Windows `on_frame` fills.
        // No waiting is done here: `sync=true` delivers every frame at
        // its playing time, against the pipeline's clock.
        let vsink = make_app_sink(
            3,
            {
                let (shared, ctl, ctx, skip, resync, eos) = (shared.clone(), ctl.clone(), ctx.clone(), skip_until.clone(), resync.clone(), eos_tx.clone());
                gst_app::AppSinkCallbacks::builder()
                    .new_sample(move |sink| {
                        if ctl.stop.load(Ordering::Relaxed) {
                            return Ok(gst::FlowSuccess::Ok);
                        }
                        let Ok(sample) = sink.pull_sample() else { return Ok(gst::FlowSuccess::Ok) };
                        let Some(buf) = sample.buffer() else { return Ok(gst::FlowSuccess::Ok) };
                        let Some(ts) = buf.pts().or_else(|| buf.dts()) else { return Ok(gst::FlowSuccess::Ok) };
                        let secs = ts.seconds_f64();
                        if secs + 0.02 < f64::from_bits(skip.load(Ordering::Relaxed)) {
                            return Ok(gst::FlowSuccess::Ok);
                        }
                        let Some(caps) = sample.caps() else { return Ok(gst::FlowSuccess::Ok) };
                        let Ok(info) = gst_video::VideoInfo::from_caps(caps) else { return Ok(gst::FlowSuccess::Ok) };
                        let Ok(map) = buf.map_readable() else { return Ok(gst::FlowSuccess::Ok) };
                        let Some(img) = frame_image(&info, map.as_slice()) else { return Ok(gst::FlowSuccess::Ok) };
                        // The first frame shown after a seek: the sound
                        // restarts at its position.
                        if resync.swap(false, Ordering::Relaxed) {
                            if let Ok(mut a) = ctl.audio_seek.lock() {
                                *a = Some((secs, ctl.audio_gen.load(Ordering::Relaxed)));
                            }
                        }
                        // The clock cell the sound follows: kept alive
                        // while the picture runs, `None` while it doesn't.
                        let clock = ctl.clock.lock().ok().and_then(|c| *c).unwrap_or((Instant::now(), secs));
                        if let Ok(mut c) = ctl.clock.lock() {
                            *c = (!ctl.paused.load(Ordering::Relaxed)).then_some(clock);
                        }
                        if let Ok(mut s) = shared.lock() {
                            s.loading = false;
                            s.started = true;
                            s.frame = Some(img);
                            s.position = secs;
                        }
                        ctx.request_repaint();
                        Ok(gst::FlowSuccess::Ok)
                    })
                    .eos(move |_| {
                        let _ = eos.send(());
                    })
                    .build()
            },
        )?;

        // The sound: Windows' `on_format` + `on_chunk` + `send`, in a
        // callback instead of a thread; blocks carry (generation, the
        // buffer's pts in seconds, samples) for the audio output's own
        // step-keeping.
        let asink = make_app_sink(
            8,
            {
                let (shared, ctl, leaving, tx, tx_eos) = (shared.clone(), ctl.clone(), leaving.clone(), tx.clone(), tx.clone());
                let mut rx = Some(rx);
                let mut done = false;
                gst_app::AppSinkCallbacks::builder()
                    .new_sample(move |sink| {
                        if done || ctl.stop.load(Ordering::Relaxed) || leaving.load(Ordering::Relaxed) {
                            return Ok(gst::FlowSuccess::Ok);
                        }
                        let Ok(sample) = sink.pull_sample() else { return Ok(gst::FlowSuccess::Ok) };
                        let Some(buf) = sample.buffer() else { return Ok(gst::FlowSuccess::Ok) };
                        let Some(ts) = buf.pts().or_else(|| buf.dts()) else { return Ok(gst::FlowSuccess::Ok) };
                        let Some(st) = sample.caps().and_then(|c| c.structure(0)) else { return Ok(gst::FlowSuccess::Ok) };
                        let (Ok(channels), Ok(rate)) = (st.get::<i32>("channels"), st.get::<i32>("rate")) else {
                            done = true;
                            return Ok(gst::FlowSuccess::Ok);
                        };
                        let (Ok(channels), Ok(rate)) = (u16::try_from(channels), u32::try_from(rate)) else {
                            done = true;
                            return Ok(gst::FlowSuccess::Ok);
                        };
                        if channels == 0 || rate == 0 {
                            done = true;
                            return Ok(gst::FlowSuccess::Ok);
                        }
                        // The format is known: the queue goes to the audio
                        // output, once (Windows' `on_format`).
                        if let Some(rx) = rx.take() {
                            let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
                            s.audio = Some((channels, rate, rx));
                        }
                        let Ok(map) = buf.map_readable() else { return Ok(gst::FlowSuccess::Ok) };
                        let pcm = as_f32(map.as_slice());
                        if pcm.is_empty() {
                            return Ok(gst::FlowSuccess::Ok);
                        }
                        let Some(sender) = tx.lock().ok().and_then(|t| t.clone()) else {
                            done = true;
                            return Ok(gst::FlowSuccess::Ok);
                        };
                        // Windows' `send`: room without blocking for good,
                        // so stop / seek / teardown stay prompt.
                        let mut block = (ctl.audio_gen.load(Ordering::Relaxed), ts.seconds_f64(), pcm);
                        loop {
                            if ctl.stop.load(Ordering::Relaxed) || leaving.load(Ordering::Relaxed) {
                                return Ok(gst::FlowSuccess::Ok);
                            }
                            match sender.try_send(block) {
                                Ok(()) => break,
                                Err(mpsc::TrySendError::Full(b)) => {
                                    // A seek is waiting: this block is stale anyway.
                                    if ctl.audio_seek.lock().map(|s| s.is_some()).unwrap_or(false) || ctl.seek.lock().map(|s| s.is_some()).unwrap_or(false) {
                                        break;
                                    }
                                    block = b;
                                    std::thread::sleep(Duration::from_millis(10));
                                }
                                Err(mpsc::TrySendError::Disconnected(_)) => {
                                    done = true;
                                    break;
                                }
                            }
                        }
                        Ok(gst::FlowSuccess::Ok)
                    })
                    .eos(move |_| {
                        // The track ended: close the queue, so the audio
                        // output finishes the blocks it is holding.
                        if let Ok(mut t) = tx_eos.lock() {
                            *t = None;
                        }
                    })
                    .build()
            },
        )?;

        let pipeline = gst::Pipeline::with_name("rustcord-video");
        // Every step says which call failed, so the player's message (and
        // the log) names it instead of the same five words for all of
        // them.
        let parts: [&gst::Element; 7] = [&decoder, &vconv, &vfilter, vsink.upcast_ref(), &aconv, &afilter, asink.upcast_ref()];
        let names = ["uridecodebin", "videoconvert", "picture filter", "picture sink", "audioconvert", "sound filter", "sound sink"];
        for (name, el) in names.iter().zip(parts) {
            pipeline
                .add(el)
                .map_err(|_| format!("couldn't assemble the pipeline: add failed: {name}"))?;
        }
        vconv.link(&vfilter)
            .map_err(|_| "couldn't assemble the pipeline: link failed: videoconvert -> picture filter".to_string())?;
        vfilter.link(&vsink)
            .map_err(|_| "couldn't assemble the pipeline: link failed: picture filter -> picture sink".to_string())?;
        aconv.link(&afilter)
            .map_err(|_| "couldn't assemble the pipeline: link failed: audioconvert -> sound filter".to_string())?;
        afilter.link(&asink)
            .map_err(|_| "couldn't assemble the pipeline: link failed: sound filter -> sound sink".to_string())?;

        // The tracks appear as the file is probed: the picture to the BGRA
        // branch, the sound to the F32 branch, anything else (subtitles)
        // left unlinked. Linking a pad syncs its state with the decoder's.
        decoder.connect_pad_added({
            let (vconv, aconv) = (vconv.clone(), aconv.clone());
            move |_, pad| {
                let caps = pad.current_caps().unwrap_or_else(|| pad.query_caps(None));
                let Some(name) = caps.structure(0).map(|s| s.name().to_string()) else { return };
                let head = if name.starts_with("video/") {
                    &vconv
                } else if name.starts_with("audio/") {
                    &aconv
                } else {
                    return;
                };
                let Some(head_pad) = head.static_pad("sink") else { return };
                if pad.link(&head_pad).is_err() {
                    log::debug!("video: couldn't link the {name} stream");
                }
            }
        });

        let bus = pipeline.bus().ok_or("no bus on the video pipeline")?;
        if pipeline.set_state(gst::State::Playing).is_err() {
            return Err("couldn't start the stream".into());
        }
        let _guard = PipelineGuard { pipeline: &pipeline, leaving: &leaving };

        let started_at = Instant::now();
        let mut paused_now = false;
        let mut have_duration = false;
        loop {
            if ctl.stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            // Pause / resume move the whole pipeline: no frames are
            // delivered and the clock stops with them (Windows holds its
            // last frame the same way).
            let want_paused = ctl.paused.load(Ordering::Relaxed);
            if want_paused != paused_now {
                paused_now = want_paused;
                let _ = pipeline.set_state(if want_paused { gst::State::Paused } else { gst::State::Playing });
                if want_paused {
                    ctl.set_clock(None);
                }
            }
            // A seek: flush both branches to the new position at once,
            // re-anchor the clock, and show nothing before it.
            if let Some(secs) = ctl.seek.lock().ok().and_then(|mut s| s.take()) {
                skip_until.store(secs.max(0.0).to_bits(), Ordering::Relaxed);
                resync.store(true, Ordering::Relaxed);
                ctl.set_clock(None);
                if let Ok(at) = gst::ClockTime::try_from_seconds_f64(secs.max(0.0)) {
                    let _ = pipeline.seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, at);
                }
            }
            // The duration becomes known once the stream is prerolled.
            if !have_duration {
                if let Some(d) = pipeline.query_duration::<gst::ClockTime>() {
                    if let Ok(mut s) = shared.lock() {
                        s.duration = Some(d.seconds_f64());
                    }
                    have_duration = true;
                }
            }
            if let Some(msg) = bus.timed_pop(gst::ClockTime::from_seconds_f64(POLL)) {
                if let gst::MessageView::Error(e) = msg.view() {
                    // (Without the address: attachment links are signed.)
                    return Err(e.error().message().replace(source, "the address"));
                }
            }
            // The picture's own end (the sound may have one of its own,
            // which only closes its queue).
            if eos_rx.try_recv().is_ok() {
                return Ok(());
            }
            if !shared.lock().map(|s| s.started).unwrap_or(true) && started_at.elapsed() > START_TIMEOUT {
                return Err("couldn't open the stream".into());
            }
        }
    }
}

/// Is this attachment a video Discord would play inline?
pub fn is_video(filename: &str, content_type: Option<&str>) -> bool {
    if content_type.is_some_and(|c| c.starts_with("video/")) {
        return true;
    }
    let f = filename.to_ascii_lowercase();
    [".mp4", ".mov", ".webm", ".m4v"].iter().any(|e| f.ends_with(e))
}

/// "1:05" / "1:02:03".
pub fn fmt_time(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mono sound at 100 samples a second, fed from `rx`.
    fn source(rx: Receiver<Block>, ctl: &Arc<Ctl>) -> StreamSource {
        let one = std::num::NonZero::new(1).unwrap();
        let rate = std::num::NonZero::new(100).unwrap();
        StreamSource { rx, ctl: ctl.clone(), current: Vec::new().into_iter(), channels: one, rate, held: None, exact: true, gen: 0 }
    }

    #[test]
    fn sound_close_to_the_picture_plays_on_and_further_off_is_put_back_in_step() {
        assert_eq!(step(0.1, false), Step::Play);
        assert_eq!(step(-0.1, false), Step::Play);
        assert_eq!(step(0.5, false), Step::Skip(0.5));
        assert_eq!(step(-0.5, false), Step::Wait);
        // While a correction is under way, any gap is closed.
        assert_eq!(step(0.01, true), Step::Skip(0.01));
        assert_eq!(step(-0.01, true), Step::Wait);
        assert_eq!(step(0.0, true), Step::Play);
    }

    #[test]
    fn a_sound_that_is_ready_late_starts_where_the_picture_is() {
        let (tx, rx) = sync_channel::<Block>(16);
        let ctl = Arc::new(Ctl::default());
        ctl.set_clock(Some((Instant::now(), 35.0)));
        for i in 0..5 {
            tx.send((0, i as f64 * 10.0, vec![(i + 1) as f32; 1000])).unwrap();
        }
        let mut src = source(rx, &ctl);
        // The three blocks before the picture are cut whole, the one it is in from where it is.
        assert_eq!(src.next(), Some(4.0));
        let next = src.by_ref().take(1000).find(|s| *s != 4.0);
        // The block at 40 s waits for the picture.
        assert_eq!(next, Some(0.0));
    }

    #[test]
    fn with_no_clock_the_sound_plays_as_it_comes() {
        let (tx, rx) = sync_channel::<Block>(16);
        let ctl = Arc::new(Ctl::default());
        for i in 0..5 {
            tx.send((0, i as f64 * 10.0, vec![(i + 1) as f32; 1000])).unwrap();
        }
        assert_eq!(source(rx, &ctl).next(), Some(1.0));
    }

    #[test]
    fn sound_from_before_a_seek_is_dropped() {
        let (tx, rx) = sync_channel::<Block>(16);
        let ctl = Arc::new(Ctl::default());
        ctl.audio_gen.store(1, Ordering::Relaxed);
        tx.send((0, 0.0, vec![1.0; 100])).unwrap();
        tx.send((1, 0.0, vec![2.0; 100])).unwrap();
        assert_eq!(source(rx, &ctl).next(), Some(2.0));
    }
}
