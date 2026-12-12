// RustCord addition (not from Serein); MIT OR Apache-2.0 like the rest of the crate.
//! Webcam capture on Linux: a V4L2 device read through memory-mapped streaming
//! buffers, converted to top-down BGRA pictures and fed into the same queue as
//! the screen capture so the encoder, preview and pacing are shared.
//!
//! The few ioctls and structures needed are declared here against the V4L2
//! UAPI (linux/videodev2.h), which is frozen; the layouts assert their sizes at
//! compile time. Only the camera's uncompressed YUV 4:2:2 formats are read
//! (YUYV, then UYVY): every normal webcam offers one, and the compressed ones
//! (MJPEG, H.264) would each need their own decoder. A camera that only offers
//! those, or one driven only by libcamera without a V4L2 node, doesn't show up.

// FFI: the V4L2 ioctls and the mmap calls are unsafe, each block states what it
// relies on.
#![allow(unsafe_code)]

use super::RawFrame;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{Receiver, SyncSender, TrySendError},
};
use std::time::Duration;

const UNAVAILABLE: &str = "Cameras are unavailable on this computer";
pub(super) const OPEN_FAILED: &str = "The camera could not be opened; another app may be using it";
pub(super) const NOT_FOUND: &str = "The selected camera is not connected";
const READ_FAILED: &str = "The camera stopped sending pictures";
const NO_FORMAT: &str = "The camera has no picture format RustCord can use";

/// The camera pixel formats RustCord reads, best first. YUYV is what UVC
/// cameras offer at every size; UYVY is the byte-swapped variant some drivers
/// and bridge chips provide instead.
const YUYV: u32 = u32::from_le_bytes(*b"YUYV");
const UYVY: u32 = u32::from_le_bytes(*b"UYVY");
const FORMATS: [u32; 2] = [YUYV, UYVY];

/// The ioctls RustCord issues. `_IOWR('V', nr, size)`, the generic encoding
/// (x86_64, aarch64); the sizes are the structures below.
const fn iowr(nr: u8, size: usize) -> u64 {
    (3u64 << 30) | ((size as u64) << 16) | ((b'V' as u64) << 8) | nr as u64
}
/// `_IOR('V', nr, size)` — read-only answers like QUERYCAP copy to user only.
const fn ior(nr: u8, size: usize) -> u64 {
    (2u64 << 30) | ((size as u64) << 16) | ((b'V' as u64) << 8) | nr as u64
}
const QUERY_CAP: u64 = ior(0, std::mem::size_of::<Capability>());
const ENUM_FMT: u64 = iowr(2, std::mem::size_of::<FormatDescription>());
const S_FMT: u64 = iowr(5, std::mem::size_of::<Format>());
const REQBUFS: u64 = iowr(8, std::mem::size_of::<RequestBuffers>());
const QUERY_BUF: u64 = iowr(9, std::mem::size_of::<Buffer>());
const Q_BUF: u64 = iowr(15, std::mem::size_of::<Buffer>());
const DQ_BUF: u64 = iowr(17, std::mem::size_of::<Buffer>());
const S_PARM: u64 = iowr(22, std::mem::size_of::<StreamParameters>());
const STREAM_ON: u64 = (1u64 << 30) | (4u64 << 16) | ((b'V' as u64) << 8) | 18;
const STREAM_OFF: u64 = (1u64 << 30) | (4u64 << 16) | ((b'V' as u64) << 8) | 19;
const ENUM_FRAMESIZES: u64 = iowr(74, std::mem::size_of::<FrameSize>());
const ENUM_FRAMEINTERVALS: u64 = iowr(75, std::mem::size_of::<FrameInterval>());

const BUF_TYPE_CAPTURE: u32 = 1;
const MEMORY_MMAP: u32 = 1;
const CAP_VIDEO_CAPTURE: u32 = 0x0000_0001;
const CAP_STREAMING: u32 = 0x0400_0000;
const FMT_COMPRESSED: u32 = 0x0001;
const SIZE_DISCRETE: u32 = 1;
const SIZE_STEPWISE: u32 = 2;

// ---- The pieces of the UAPI RustCord uses -------------------------------------------

#[repr(C)]
struct Capability {
    driver: [u8; 16],
    card: [u8; 32],
    bus_info: [u8; 32],
    version: u32,
    capabilities: u32,
    device_caps: u32,
    reserved: [u32; 3],
}
const _: () = assert!(std::mem::size_of::<Capability>() == 104);

#[repr(C)]
struct FormatDescription {
    index: u32,
    type_: u32,
    flags: u32,
    description: [u8; 32],
    pixelformat: u32,
    mbus_code: u32,
    reserved: [u32; 3],
}
const _: () = assert!(std::mem::size_of::<FormatDescription>() == 64);

#[repr(C)]
#[derive(Clone, Copy)]
struct Fraction {
    numerator: u32,
    denominator: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
union FrameSizeUnion {
    discrete: (u32, u32),
    stepwise: (u32, u32, u32, u32, u32, u32),
}

#[repr(C)]
#[derive(Clone, Copy)]
struct FrameSize {
    index: u32,
    pixel_format: u32,
    type_: u32,
    union_: FrameSizeUnion,
    reserved: [u32; 2],
}
const _: () = assert!(std::mem::size_of::<FrameSize>() == 44);

#[repr(C)]
#[derive(Clone, Copy)]
union FrameIntervalUnion {
    discrete: Fraction,
    stepwise: (Fraction, Fraction, Fraction),
}

#[repr(C)]
#[derive(Clone, Copy)]
struct FrameInterval {
    index: u32,
    pixel_format: u32,
    width: u32,
    height: u32,
    type_: u32,
    union_: FrameIntervalUnion,
    reserved: [u32; 2],
}
const _: () = assert!(std::mem::size_of::<FrameInterval>() == 52);

/// The single-planar picture format. The union sits 8 bytes in (the C one
/// carries a pointer-bearing member, so it is 8-aligned) and is 200 bytes:
/// together 208, which the ioctl size encodes.
#[repr(C)]
#[derive(Clone, Copy)]
union FormatUnion {
    pix: [u32; 12],
    raw: [u8; 200],
}

#[repr(C)]
struct Format {
    type_: u32,
    reserved: u32,
    union_: FormatUnion,
}
const _: () = assert!(std::mem::size_of::<Format>() == 208);

impl Format {
    /// The picture format the union currently holds (offsets of
    /// `v4l2_pix_format`: width, height, pixelformat, bytesperline).
    fn pix(&self) -> (u32, u32, u32, u32) {
        // SAFETY: Reading the pix variant the S_FMT ioctl filled.
        unsafe {
            let pix = self.union_.pix;
            (pix[0], pix[1], pix[2], pix[4])
        }
    }

    fn set_pix(&mut self, type_: u32, width: u32, height: u32, pixelformat: u32) {
        self.type_ = type_;
        // (Writing a union field is safe; only reading one is not.)
        self.union_.pix = [width, height, pixelformat, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CaptureParameters {
    capability: u32,
    capture_mode: u32,
    time_per_frame: Fraction,
    extended_mode: u32,
    read_buffers: u32,
    reserved: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
union ParametersUnion {
    capture: CaptureParameters,
    raw: [u8; 200],
}

#[repr(C)]
struct StreamParameters {
    type_: u32,
    union_: ParametersUnion,
}
const _: () = assert!(std::mem::size_of::<StreamParameters>() == 204);

impl StreamParameters {
    fn with_fps(type_: u32, fps: u32) -> Self {
        Self {
            type_,
            union_: ParametersUnion {
                capture: CaptureParameters {
                    capability: 0,
                    capture_mode: 0,
                    time_per_frame: Fraction { numerator: 1, denominator: fps },
                    extended_mode: 0,
                    read_buffers: 0,
                    reserved: [0; 2],
                },
            },
        }
    }
}

#[repr(C)]
struct RequestBuffers {
    count: u32,
    type_: u32,
    memory: u32,
    capabilities: u32,
    flags: u32,
}
const _: () = assert!(std::mem::size_of::<RequestBuffers>() == 20);

#[repr(C)]
#[derive(Clone, Copy)]
struct Timecode {
    type_: u32,
    flags: u32,
    frames: u8,
    seconds: u8,
    minutes: u8,
    hours: u8,
    user_bits: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
union BufferUnion {
    offset: u32,
    userptr: u64,
    fd: i32,
}

#[repr(C)]
struct Buffer {
    index: u32,
    type_: u32,
    bytes_used: u32,
    flags: u32,
    field: u32,
    timestamp: (i64, i64),
    timecode: Timecode,
    sequence: u32,
    memory: u32,
    union_: BufferUnion,
    length: u32,
    reserved2: u32,
    request_fd: i32,
}
const _: () = assert!(std::mem::size_of::<Buffer>() == 88);

/// An opened V4L2 device on one thread.
struct Device {
    fd: i32,
}

impl Device {
    fn open(path: &str) -> Result<Self, &'static str> {
        // SAFETY: Opening a device node read-write; the fd is closed in Drop.
        let fd = unsafe { libc::open(path.as_ptr().cast(), libc::O_RDWR | libc::O_CLOEXEC) };
        if fd < 0 {
            return Err(OPEN_FAILED);
        }
        Ok(Self { fd })
    }

    /// One ioctl with a structure argument (`false`: the driver said no,
    /// usually EINVAL "no more entries" on an enumeration).
    fn call<T>(&self, request: u64, argument: &mut T) -> bool {
        // SAFETY: The request and the structure match; V4L2 ioctls are the
        // kernel's frozen UAPI.
        unsafe { libc::ioctl(self.fd, request as libc::c_ulong, argument as *mut T as *mut libc::c_void) == 0 }
    }

    fn capabilities(&self) -> Result<Capability, &'static str> {
        // SAFETY: A zeroed capability record for the ioctl to fill.
        let mut capability: Capability = unsafe { std::mem::zeroed() };
        if !self.call(QUERY_CAP, &mut capability) {
            return Err(OPEN_FAILED);
        }
        Ok(capability)
    }

    /// Every uncompressed picture format the device captures.
    fn formats(&self) -> Vec<FormatDescription> {
        let mut out = Vec::new();
        for index in 0..128u32 {
            // SAFETY: A zeroed record for the ioctl to fill.
            let mut format: FormatDescription = unsafe { std::mem::zeroed() };
            format.index = index;
            format.type_ = BUF_TYPE_CAPTURE;
            if !self.call(ENUM_FMT, &mut format) {
                break;
            }
            if format.flags & FMT_COMPRESSED == 0 {
                out.push(format);
            }
        }
        out
    }

    /// The sizes a device reports for one format: discrete ones as they are,
    /// stepwise ones walked (in case, never more than a few per camera).
    fn frame_sizes(&self, format: u32) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        for index in 0..128u32 {
            // SAFETY: A zeroed record for the ioctl to fill.
            let mut size: FrameSize = unsafe { std::mem::zeroed() };
            size.index = index;
            size.pixel_format = format;
            if !self.call(ENUM_FRAMESIZES, &mut size) {
                break;
            }
            // SAFETY: The union variant the type_ field names.
            match size.type_ {
                SIZE_DISCRETE => unsafe {
                    let (width, height) = size.union_.discrete;
                    out.push((width, height));
                },
                SIZE_STEPWISE => unsafe {
                    let (min_width, max_width, step_width, min_height, max_height, step_height) =
                        size.union_.stepwise;
                    let mut width = min_width.max(2);
                    let mut height = min_height.max(2);
                    loop {
                        out.push((width, height));
                        if (width >= max_width && height >= max_height) || out.len() >= 32 {
                            break;
                        }
                        width = width.saturating_add(step_width.max(1)).min(max_width.max(2));
                        height = height.saturating_add(step_height.max(1)).min(max_height.max(2));
                    }
                },
                _ => {}
            }
        }
        out
    }

    /// The most pictures a second the device offers for one size.
    fn frame_rate(&self, format: u32, width: u32, height: u32) -> f32 {
        let mut best = 0.0f32;
        for index in 0..128u32 {
            // SAFETY: A zeroed record for the ioctl to fill.
            let mut interval: FrameInterval = unsafe { std::mem::zeroed() };
            interval.index = index;
            interval.pixel_format = format;
            interval.width = width;
            interval.height = height;
            if !self.call(ENUM_FRAMEINTERVALS, &mut interval) {
                break;
            }
            // SAFETY: The union variant the type_ field names.
            let fps = match interval.type_ {
                SIZE_DISCRETE => unsafe {
                    let fraction = interval.union_.discrete;
                    fraction.denominator as f32 / fraction.numerator.max(1) as f32
                },
                SIZE_STEPWISE => unsafe {
                    let (_, max, _) = interval.union_.stepwise;
                    max.denominator as f32 / max.numerator.max(1) as f32
                },
                _ => 0.0,
            };
            best = best.max(fps);
        }
        best
    }

    /// Ask for a format and an interval, and return what the driver granted.
    fn set_format(&self, format: u32, want: (u32, u32), fps: u32) -> Result<(u32, u32, u32), &'static str> {
        // SAFETY: A zeroed format record, the pix variant filled in.
        let mut picture: Format = unsafe { std::mem::zeroed() };
        picture.set_pix(BUF_TYPE_CAPTURE, want.0, want.1, format);
        if !self.call(S_FMT, &mut picture) {
            return Err(OPEN_FAILED);
        }
        let (width, height, granted, bytes_per_line) = picture.pix();
        if granted != format || width < 2 || height < 2 {
            return Err(NO_FORMAT);
        }
        // SAFETY: A zeroed parameters record, the capture variant filled in.
        let mut parameters = StreamParameters::with_fps(BUF_TYPE_CAPTURE, fps);
        let _ = self.call(S_PARM, &mut parameters);
        Ok((width, height, bytes_per_line))
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: The fd opened in `open`.
        unsafe { libc::close(self.fd) };
    }
}

// ---- Cameras ------------------------------------------------------------------------

/// A connected camera. `id` is derived from the device's bus information, so it
/// stays the same across restarts and replugging into the same port.
pub(crate) struct DeviceInfo {
    pub id: u64,
    pub name: String,
}

pub(crate) struct Outputs {
    pub frames: SyncSender<RawFrame>,
    pub recycle: Receiver<Vec<u8>>,
    /// Set when the camera fails or is unplugged.
    pub stop: Arc<AtomicBool>,
    /// A picture the encoder has not taken yet; newer ones are skipped meanwhile.
    pub pending: Arc<AtomicBool>,
    /// The worker's cancellation.
    pub cancel: Arc<AtomicBool>,
}

/// The /dev/videoN paths, smallest first (a camera's picture node answers
/// before its metadata node).
fn video_paths() -> Result<Vec<String>, &'static str> {
    let mut paths: Vec<String> = std::fs::read_dir("/dev")
        .map_err(|_| UNAVAILABLE)?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().into_string().unwrap_or_default())
        .filter(|name| {
            let number = name.strip_prefix("video").unwrap_or("");
            !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
        })
        .map(|name| format!("/dev/{name}"))
        .collect();
    paths.sort();
    Ok(paths)
}

/// Every V4L2 capture device under /dev (blocking: opens each for a moment).
/// A camera appears twice in the kernel's scheme (the second node is metadata
/// only); only the ones with a picture format and streaming I/O are listed.
pub(crate) fn devices() -> Result<Vec<DeviceInfo>, &'static str> {
    let mut found = Vec::new();
    for path in video_paths()? {
        let Ok(device) = Device::open(&path) else { continue };
        let Ok(capability) = device.capabilities() else { continue };
        let captures = capability.capabilities & (CAP_VIDEO_CAPTURE | CAP_STREAMING)
            == (CAP_VIDEO_CAPTURE | CAP_STREAMING)
            // Old drivers that predate `device_caps` report everything in
            // `capabilities`; the device may still be metadata-only, so the
            // formats decide in the end.
            || capability.capabilities & CAP_VIDEO_CAPTURE == CAP_VIDEO_CAPTURE
                && device.formats().iter().any(|format| FORMATS.contains(&format.pixelformat));
        if !captures {
            continue;
        }
        if !FORMATS
            .iter()
            .any(|format| !device.frame_sizes(*format).is_empty())
        {
            continue;
        }
        // `bus_info` is stable per port ("usb-0000:00:14.0-2", "platform:…");
        // two nodes of one camera share it, so a duplicate is the metadata node.
        let bus = bytes(&capability.bus_info);
        let id = super::camera_id(&bus);
        if found.iter().any(|listed: &DeviceInfo| listed.id == id) {
            continue;
        }
        found.push(DeviceInfo { id, name: bytes(&capability.card) });
    }
    Ok(found)
}

/// A NUL-padded field of a capability record.
fn bytes(field: &[u8]) -> String {
    let end = field.iter().position(|byte| *byte == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

/// The device whose bus information hashes to `id`.
fn find(id: u64) -> Result<(Device, String), &'static str> {
    for path in video_paths()? {
        if let Ok(device) = Device::open(&path) {
            if let Ok(capability) = device.capabilities() {
                if super::camera_id(&bytes(&capability.bus_info)) == id {
                    return Ok((device, path));
                }
            }
        }
    }
    Err(NOT_FOUND)
}

/// The format to open a camera at: the largest size of a readable format not
/// above `want`, at 24 pictures a second or more where the camera has one.
fn best_format(device: &Device, want: (u32, u32)) -> Option<(u32, u32, u32)> {
    let mut best: Option<(u32, u32, u32, i64)> = None;
    for format in FORMATS {
        for (width, height) in device.frame_sizes(format) {
            let fps = device.frame_rate(format, width, height);
            // Formats that fit rank by size; larger ones rank below every
            // fitting one, smallest first. A slow format loses to any normal
            // one of its group (the scoring the Windows cameras use).
            let fits = width <= want.0 && height <= want.1;
            let pixels = i64::from(width) * i64::from(height);
            let mut score = if fits { pixels } else { -pixels };
            if fps < 23.5 {
                score -= 1 << 40;
            }
            if !fits {
                score -= 1 << 36;
            }
            if best.as_ref().is_none_or(|(_, _, _, top)| score > *top) {
                best = Some((format, width, height, score));
            }
        }
    }
    best.map(|(format, width, height, _)| (format, width, height))
}

/// The picture size `id` will deliver when asked for `want` (blocking: opens
/// the camera briefly).
pub(crate) fn size(id: u64, want: (u32, u32)) -> Result<(u32, u32), &'static str> {
    let (device, _) = find(id)?;
    let (_, width, height) = best_format(&device, want).ok_or(NO_FORMAT)?;
    Ok((width, height))
}

/// A running camera. Dropping it stops reading and releases the device.
pub(crate) struct Camera {
    halt: Arc<AtomicBool>,
}
impl Drop for Camera {
    fn drop(&mut self) {
        self.halt.store(true, Ordering::Release);
    }
}

impl Camera {
    /// Open the camera and start reading. Returns once it is open (or failed to).
    pub(crate) fn start(id: u64, want: (u32, u32), outputs: Outputs) -> Result<Self, &'static str> {
        let halt = Arc::new(AtomicBool::new(false));
        let stopping = halt.clone();
        let (opened_send, opened) = std::sync::mpsc::sync_channel::<Result<(), &'static str>>(1);
        std::thread::Builder::new()
            .name("rustcord-camera".into())
            .spawn(move || {
                let ended = read_loop(id, want, &outputs, &stopping, opened_send);
                if let Err(error) = ended {
                    log::warn!("voice camera: {error}");
                    if !stopping.load(Ordering::Acquire) {
                        outputs.stop.store(true, Ordering::Release);
                    }
                }
            })
            .map_err(|_| UNAVAILABLE)?;
        opened
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| OPEN_FAILED)??;
        Ok(Self { halt })
    }
}

/// Open the camera and read pictures until it stops or the worker cancels.
/// Returns how it ended: `Ok(())` when stopping or cancelled, or the reason.
fn read_loop(
    id: u64,
    want: (u32, u32),
    outputs: &Outputs,
    stopping: &Arc<AtomicBool>,
    opened: std::sync::mpsc::SyncSender<Result<(), &'static str>>,
) -> Result<(), &'static str> {
    let Outputs { frames, recycle, stop, pending, cancel } = outputs;
    // The device and its buffers live and die on this thread.
    let device = match find(id) {
        Ok((device, _)) => device,
        Err(error) => {
            let _ = opened.send(Err(error));
            return Err(error);
        }
    };
    let streaming = match stream(&device, want) {
        Ok(streaming) => {
            let _ = opened.send(Ok(()));
            streaming
        }
        Err(error) => {
            let _ = opened.send(Err(error));
            return Err(error);
        }
    };
    read_pictures(&device, streaming, frames, recycle, stop, pending, cancel, stopping)
}

/// Pick the format, map the streaming buffers and start the camera. Returns
/// what was granted: format, size, row bytes, and the mapped buffers.
fn stream(device: &Device, want: (u32, u32)) -> Result<Streaming, &'static str> {
    let (format, width, height) = best_format(device, want).ok_or(NO_FORMAT)?;
    let (width, height, bytes_per_line) = device.set_format(format, (width, height), 30)?;
    // Four memory-mapped buffers: the kernel writes into them in place.
    // SAFETY: A zeroed request for the ioctl to fill.
    let mut request: RequestBuffers = unsafe { std::mem::zeroed() };
    request.count = 4;
    request.type_ = BUF_TYPE_CAPTURE;
    request.memory = MEMORY_MMAP;
    if !device.call(REQBUFS, &mut request) || request.count < 2 {
        return Err(OPEN_FAILED);
    }
    // SAFETY: A zeroed request for the ioctl to fill.
    let mut request: RequestBuffers = unsafe { std::mem::zeroed() };
    request.count = 4;
    request.type_ = BUF_TYPE_CAPTURE;
    request.memory = MEMORY_MMAP;
    if !device.call(REQBUFS, &mut request) || request.count < 2 {
        return Err(OPEN_FAILED);
    }
    let mut maps: Vec<(*mut u8, usize)> = Vec::new();
    for index in 0..request.count {
        // SAFETY: A zeroed buffer record for the ioctl to fill.
        let mut buffer: Buffer = unsafe { std::mem::zeroed() };
        buffer.index = index;
        buffer.type_ = BUF_TYPE_CAPTURE;
        buffer.memory = MEMORY_MMAP;
        if !device.call(QUERY_BUF, &mut buffer) {
            return Err(OPEN_FAILED);
        }
        // SAFETY: The offset the kernel named, mapped read-only for the
        // process; unmapped in Drop.
        let address = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                buffer.length as usize,
                libc::PROT_READ,
                libc::MAP_SHARED,
                device.fd,
                buffer.union_.offset as libc::off_t,
            )
        };
        if address as isize == -1 || buffer.length == 0 {
            return Err(OPEN_FAILED);
        }
        maps.push((address.cast(), buffer.length as usize));
        buffer.index = index;
        if !device.call(Q_BUF, &mut buffer) {
            return Err(OPEN_FAILED);
        }
    }
    let mut mode: u32 = BUF_TYPE_CAPTURE;
    // SAFETY: The argument STREAMON takes (the buffer type).
    if unsafe { libc::ioctl(device.fd, STREAM_ON as libc::c_ulong, &mut mode as *mut u32 as *mut libc::c_void) } != 0 {
        return Err(OPEN_FAILED);
    }
    Ok(Streaming { format, width, height, bytes_per_line, maps })
}

/// What a streaming camera holds: the format as granted and its mappings.
struct Streaming {
    format: u32,
    width: u32,
    height: u32,
    bytes_per_line: u32,
    /// The mapped buffers, one per index: address and length.
    maps: Vec<(*mut u8, usize)>,
}

impl Drop for Streaming {
    fn drop(&mut self) {
        for (address, length) in &self.maps {
            // SAFETY: The mappings `stream` made, never shared further.
            unsafe {
                let _ = libc::munmap(address.cast(), *length);
            }
        }
    }
}

impl Streaming {
    /// The mapped buffer of `index`, for the duration of the call.
    fn plane(&self, index: usize) -> Option<&[u8]> {
        let (address, length) = *self.maps.get(index)?;
        // SAFETY: The mapping `stream` made, alive until its Drop.
        Some(unsafe { std::slice::from_raw_parts(address.cast_const(), length) })
    }
}

fn read_pictures(
    device: &Device,
    streaming: Streaming,
    frames: &SyncSender<RawFrame>,
    recycle: &Receiver<Vec<u8>>,
    stop: &Arc<AtomicBool>,
    pending: &Arc<AtomicBool>,
    cancel: &Arc<AtomicBool>,
    stopping: &Arc<AtomicBool>,
) -> Result<(), &'static str> {
    let mut failures = 0u8;
    while !stopping.load(Ordering::Acquire) && !cancel.load(Ordering::Acquire) {
        // SAFETY: A zeroed buffer record for the ioctl to fill.
        let mut buffer: Buffer = unsafe { std::mem::zeroed() };
        buffer.type_ = BUF_TYPE_CAPTURE;
        buffer.memory = MEMORY_MMAP;
        if !device.call(DQ_BUF, &mut buffer) {
            failures += 1;
            if failures >= 3 {
                log::warn!("voice camera: {READ_FAILED}");
                stop.store(true, Ordering::Release);
                break;
            }
            continue;
        }
        failures = 0;
        if pending.swap(true, Ordering::AcqRel) {
            // Hand the buffer back unread.
            let _ = device.call(Q_BUF, &mut buffer);
            continue;
        }
        let frame = streaming
            .plane(buffer.index as usize)
            .and_then(|plane| {
                let bytes = plane
                    .len()
                    .min(buffer.bytes_used as usize)
                    .min(streaming.bytes_per_line as usize * streaming.height as usize);
                convert_picture(
                    &plane[..bytes],
                    streaming.format,
                    streaming.width,
                    streaming.height,
                    streaming.bytes_per_line as usize,
                    recycle,
                )
            });
        // Hand the buffer back, whatever happened to its picture.
        let _ = device.call(Q_BUF, &mut buffer);
        if let Some(frame) = frame {
            match frames.try_send(frame) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => pending.store(false, Ordering::Release),
                Err(TrySendError::Disconnected(_)) => break,
            }
        } else {
            pending.store(false, Ordering::Release);
        }
    }
    // SAFETY: Stopping the stream this device started.
    unsafe {
        let mut mode: u32 = BUF_TYPE_CAPTURE;
        let _ = libc::ioctl(device.fd, STREAM_OFF as libc::c_ulong, &mut mode as *mut u32 as *mut libc::c_void);
    }
    Ok(())
}

/// One V4L2 picture into a BGRA `RawFrame`, in the size the camera was opened
/// at (YUYV and UYVY are 4 bytes per two pixels).
fn convert_picture(
    picture: &[u8],
    format: u32,
    width: u32,
    height: u32,
    bytes_per_line: usize,
    recycle: &Receiver<Vec<u8>>,
) -> Option<RawFrame> {
    if bytes_per_line < width as usize * 2 || picture.len() < bytes_per_line * height as usize {
        return None;
    }
    let mut data = recycle.try_recv().unwrap_or_default();
    data.resize(width as usize * height as usize * 4, 0);
    if format == UYVY {
        uyvy_to_bgra(picture, width, height, bytes_per_line, &mut data);
    } else {
        yuyv_to_bgra(picture, width, height, bytes_per_line, &mut data);
    }
    // The picture the encoder sees is packed BGRA: rows of `width * 4`.
    Some(RawFrame { width, height, stride: width as usize * 4, data })
}

/// YUYV 4:2:2 into BGRA, BT.601 limited range — what the encoder's own BGRA
/// converter inverts. Every two pixels share one U and one V.
pub(super) fn yuyv_to_bgra(src: &[u8], width: u32, height: u32, bytes_per_line: usize, dst: &mut [u8]) {
    yuv422_to_bgra::<false>(src, width, height, bytes_per_line, dst)
}

/// The same for UYVY, whose U and V trade places with the first Y.
pub(super) fn uyvy_to_bgra(src: &[u8], width: u32, height: u32, bytes_per_line: usize, dst: &mut [u8]) {
    yuv422_to_bgra::<true>(src, width, height, bytes_per_line, dst)
}

fn yuv422_to_bgra<const SWAPPED: bool>(
    src: &[u8],
    width: u32,
    height: u32,
    bytes_per_line: usize,
    dst: &mut [u8],
) {
    let (width, height) = (width as usize, height as usize);
    for row in 0..height {
        let Some(source) = src.get(row * bytes_per_line..) else { break };
        let Some(out) = dst.get_mut(row * width * 4..).map(|out| &mut out[..width * 4]) else {
            break;
        };
        for pair in 0..width / 2 {
            // One chroma pair, two luma: Y0 U Y1 V (or U Y0 V Y1).
            let base = pair * 4;
            let (y0, u, y1, v) = if SWAPPED {
                (source[base + 1], source[base], source[base + 3], source[base + 2])
            } else {
                (source[base], source[base + 1], source[base + 2], source[base + 3])
            };
            let (u, v) = (i32::from(u) - 128, i32::from(v) - 128);
            // Fixed point 1.10: the inverse of the encoder's BGRA→YUV
            // coefficients (see convert.rs; 1.164, 2.018, 0.391, 0.813, 1.596).
            let decode = |y: u8| -> [u8; 3] {
                let y = (i32::from(y) - 16) * 1192;
                let b = (y + 2066 * v) >> 10;
                let g = (y - 400 * u - 833 * v) >> 10;
                let r = (y + 1634 * u) >> 10;
                [b.clamp(0, 255) as u8, g.clamp(0, 255) as u8, r.clamp(0, 255) as u8]
            };
            let [b0, g0, r0] = decode(y0);
            let [b1, g1, r1] = decode(y1);
            let base = pair * 8;
            out[base..base + 8].copy_from_slice(&[b0, g0, r0, 255, b1, g1, r1, 255]);
        }
        // An odd width (no camera has one) leaves its last pixel unlit.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yuyv_decodes_bt601_limited_range() {
        // YUYV: Y0 U Y1 V. White (Y=235), mid grey (128), black (Y=16), and a
        // saturated chroma pair, into the BGRA the encoder's own converter
        // would round-trip into roughly the same values.
        let src = [235, 128, 235, 128, 128, 64, 128, 192, 16, 128, 16, 128];
        let mut out = [0u8; 24];
        yuyv_to_bgra(&src, 6, 1, 16, &mut out);
        let (b0, g0, r0) = (out[0], out[1], out[2]);
        // White stays white (within the fixed point's rounding).
        assert!((255i32 - i32::from(r0)).abs() <= 4, "white R {r0}");
        assert!((255i32 - i32::from(g0)).abs() <= 4, "white G {g0}");
        assert!((255i32 - i32::from(b0)).abs() <= 4, "white B {b0}");
        // Every pixel is opaque.
        assert!(out.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 255));
        // Black stays black.
        let (b3, g3, r3) = (out[16], out[17], out[18]);
        assert!(i32::from(r3) + i32::from(g3) + i32::from(b3) <= 12, "black {r3} {g3} {b3}");
        // A UYVY picture decodes the same when its bytes are swapped.
        let swapped = [128, 235, 128, 235];
        let mut uyvy = [0u8; 8];
        uyvy_to_bgra(&swapped, 2, 1, 8, &mut uyvy);
        let (got, want) = (uyvy[2], out[2]);
        assert!(i32::from(got) - i32::from(want) <= 1, "UYVY R {got} vs {want}");
    }
}
