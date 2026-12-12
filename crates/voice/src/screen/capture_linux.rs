// RustCord addition (not from Serein); MIT OR Apache-2.0 like the rest of the crate.
//! X11 screen and window capture for Go Live on Linux: monitors through RandR,
//! windows through the window manager's client list, read as pictures with
//! XShmGetImage (XGetImage where shared memory is unavailable), converted to the
//! same top-down BGRA queue as the Windows capture so the encoder, preview and
//! pacing are shared.
//!
//! RustCord on Linux always runs as an X11 window (XWayland on a Wayland
//! desktop, see the app's `linux.rs`), so this is how sharing works there. What
//! X11 can see, XWayland windows included, can be shared; a desktop that runs
//! no X server at all (pure-Wayland session without XWayland) reports sharing
//! as unavailable. The pointer is not drawn into the pictures (the setting is
//! ignored), and system audio is not shared (the toggle stays Windows-only).
//! A window hanging off the edge of the screen stops the share: the X server
//! has no picture for the part outside it.

// FFI: the Xlib, RandR and XShm calls are unsafe, each block states what it
// relies on.
#![allow(unsafe_code)]

use super::{NativeSource, RawFrame, Settings, SourceId};
use x11_dl::xlib::{self, XImage, Xlib};
use x11_dl::xrandr::{self, XRRMonitorInfo, Xrandr};
use x11_dl::xshm::{XShmSegmentInfo, Xext};
use libc::{c_int, c_ulong};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{Receiver, SyncSender, TrySendError},
};
use std::time::{Duration, Instant};

const UNAVAILABLE: &str = "Screen sharing needs an X11 display (XWayland on Wayland)";
const NOT_FOUND: &str = "The selected screen or window is not available";
const GONE: &str = "The selected screen or window stopped sharing";
const UNSUPPORTED: &str = "The screen's picture format is not supported";

const ALL_PLANES: c_ulong = 0xffff_ffff;
/// Windows are asked for their titles and process ids through these atoms.
const NET_CLIENT_LIST: &[u8] = b"_NET_CLIENT_LIST\0";
const NET_WM_NAME: &[u8] = b"_NET_WM_NAME\0";
const NET_WM_PID: &[u8] = b"_NET_WM_PID\0";

/// The X libraries loaded once per process (x11-dl dlopen-caches each).
struct Libraries {
    xlib: Xlib,
    randr: Xrandr,
    ext: Xext,
}

fn libraries() -> Result<&'static Libraries, &'static str> {
    static LIBRARIES: std::sync::OnceLock<Result<Libraries, &'static str>> = std::sync::OnceLock::new();
    LIBRARIES
        .get_or_init(|| {
            Ok(Libraries {
                xlib: xlib::Xlib::open().map_err(|_| UNAVAILABLE)?,
                randr: xrandr::Xrandr::open().map_err(|_| UNAVAILABLE)?,
                ext: Xext::open().map_err(|_| UNAVAILABLE)?,
            })
        })
        .as_ref()
        .map_err(|error| *error)
}

/// A connection of one thread. Xlib is not thread-safe, so every user of this
/// module (sources, thumbnail, size, the capture thread) opens its own.
struct Connection {
    libraries: &'static Libraries,
    display: *mut xlib::Display,
    root: xlib::Window,
    screen: c_int,
    /// The X error handler this connection put up (restored on close).
    previous: XErrorHandler,
}

/// The X error handler's type (x11-dl spells it out at each use).
type XErrorHandler = Option<unsafe extern "C" fn(*mut xlib::Display, *mut xlib::XErrorEvent) -> c_int>;

impl Connection {
    fn open() -> Result<Self, &'static str> {
        let libraries = libraries()?;
        // SAFETY: XOpenDisplay on this thread's own connection; the null
        // pointer asks for $DISPLAY.
        let display = unsafe { (libraries.xlib.XOpenDisplay)(std::ptr::null()) };
        if display.is_null() {
            return Err(UNAVAILABLE);
        }
        // SAFETY: Errors of this connection's requests must not end the
        // process; the previous handler is put back when the connection closes.
        let previous = unsafe { (libraries.xlib.XSetErrorHandler)(Some(ignore_x_errors)) };
        // SAFETY: Plain reads of a live display.
        unsafe {
            let screen = (libraries.xlib.XDefaultScreen)(display);
            Ok(Self { libraries, display, screen, root: (libraries.xlib.XRootWindow)(display, screen), previous })
        }
    }

    fn atom(&self, name: &[u8]) -> Option<xlib::Atom> {
        // SAFETY: A NUL-terminated name interned on this connection.
        let atom = unsafe { (self.xlib().XInternAtom)(self.display, name.as_ptr().cast(), xlib::False) };
        (atom != 0).then_some(atom)
    }

    /// A window property as raw bytes (`None` when the window has none, or a
    /// format other than bytes or words).
    fn property(&self, window: xlib::Window, atom: xlib::Atom) -> Option<Vec<u8>> {
        let mut data: *mut u8 = std::ptr::null_mut();
        let mut kind: xlib::Atom = 0;
        let mut format = 0;
        let mut items = 0;
        let mut left = 0;
        // SAFETY: Out pointers are valid; the returned buffer is freed below.
        let status = unsafe {
            (self.xlib().XGetWindowProperty)(
                self.display,
                window,
                atom,
                0,
                1 << 16,
                xlib::False,
                xlib::AnyPropertyType as xlib::Atom,
                &mut kind,
                &mut format,
                &mut items,
                &mut left,
                &mut data,
            )
        };
        if status != 0 || data.is_null() {
            return None;
        }
        // SAFETY: `items` counts what was returned in the format's width.
        let value = (|| {
            let width = match format {
                8 => 1,
                16 => 2,
                32 => 4,
                _ => return None,
            };
            // SAFETY: The buffer Xlib allocated, `items` entries wide.
            Some(unsafe { std::slice::from_raw_parts(data, items as usize * width) }.to_vec())
        })();
        // SAFETY: The buffer Xlib allocated for the property.
        unsafe { (self.xlib().XFree)(data.cast()) };
        value
    }

    fn atom_name(&self, atom: xlib::Atom) -> Option<String> {
        // SAFETY: The name of an atom of this display, freed below.
        let name = unsafe { (self.xlib().XGetAtomName)(self.display, atom) };
        if name.is_null() {
            return None;
        }
        // SAFETY: XGetAtomName returns a NUL-terminated string it owns.
        let text = unsafe { std::ffi::CStr::from_ptr(name) }.to_string_lossy().into_owned();
        // SAFETY: As above.
        unsafe { (self.xlib().XFree)(name.cast()) };
        Some(text)
    }

    fn xlib(&self) -> &Xlib {
        &self.libraries.xlib
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        // SAFETY: Balanced with the handler set in `open`; then the connection.
        unsafe {
            (self.xlib().XSetErrorHandler)(self.previous);
            (self.xlib().XCloseDisplay)(self.display);
        }
    }
}

/// X errors (a window disappeared mid-picture, an unsupported depth) are
/// failures of one request, not of the process.
unsafe extern "C" fn ignore_x_errors(_display: *mut xlib::Display, event: *mut xlib::XErrorEvent) -> c_int {
    let e = unsafe { &*event };
    0
}

/// A monitor as RandR reports it: RandR 1.5's "monitors" (what a screenshot
/// tool would offer), which on the usual desktop are the connected outputs.
fn monitors(connection: &Connection) -> Result<Vec<(SourceId, String, i32, i32, u32, u32)>, &'static str> {
    let mut count: c_int = 0;
    // SAFETY: RandR's own enumeration of this display; the array is freed below.
    let array = unsafe {
        (connection.libraries.randr.XRRGetMonitors)(
            connection.display,
            connection.root,
            xlib::True,
            &mut count,
        )
    };
    if array.is_null() || count <= 0 {
        return Err(NOT_FOUND);
    }
    // SAFETY: `count` monitors were returned, freed with XRRFreeMonitors below.
    let list = unsafe { std::slice::from_raw_parts(array, count as usize) };
    let mut seen: Vec<u64> = Vec::new();
    let mut out = Vec::new();
    for monitor in list {
        let XRRMonitorInfo { name, x, y, width, height, noutput, .. } = *monitor;
        if width < 2 || height < 2 || noutput < 1 {
            continue;
        }
        let Some(name) = connection.atom_name(name) else { continue };
        // Two GPUs can name two outputs alike ("DP-1"): the second keeps its
        // name in the picker but gets its own id.
        let mut id = fnv1a(name.as_bytes());
        while seen.contains(&id) {
            id = fnv1a(format!("{name}\0{}", seen.len()).as_bytes());
        }
        seen.push(id);
        out.push((SourceId::Display(id), name, x, y, width as u32, height as u32));
    }
    // SAFETY: The monitors array XRRGetMonitors allocated.
    unsafe { (connection.libraries.randr.XRRFreeMonitors)(array) };
    if out.is_empty() {
        return Err(NOT_FOUND);
    }
    Ok(out)
}

/// The window manager's mapped, titled client windows, own ones excluded.
fn windows(connection: &Connection) -> Vec<(SourceId, String, xlib::Window)> {
    let Some(atom) = connection.atom(NET_CLIENT_LIST) else { return Vec::new() };
    let Some(list) = connection.property(connection.root, atom) else { return Vec::new() };
    let ids: Vec<xlib::Window> = list
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| u32::from_le_bytes(*word) as xlib::Window)
        .collect();
    let mut out = Vec::new();
    for id in ids {
        let own = window_pid(connection, id) == Some(unsafe { libc::getpid() } as u32);
        if own {
            continue;
        }
        let Some(title) = window_title(connection, id) else { continue };
        out.push((SourceId::Window(id), title, id));
    }
    out
}

fn window_title(connection: &Connection, window: xlib::Window) -> Option<String> {
    if let Some(bytes) = connection.atom(NET_WM_NAME).and_then(|atom| connection.property(window, atom)) {
        if let Ok(text) = String::from_utf8(bytes) {
            let trimmed = text.trim_matches('\0');
            if !trimmed.is_empty() {
                return Some(trimmed.into());
            }
        }
    }
    // SAFETY: The window manager name of a live window, freed below.
    unsafe {
        let mut text: xlib::XTextProperty = std::mem::zeroed();
        if (connection.xlib().XGetWMName)(connection.display, window, &mut text) != 0 && !text.value.is_null() {
            let bytes = std::slice::from_raw_parts(text.value, text.nitems as usize);
            let value = String::from_utf8_lossy(bytes).trim_matches('\0').to_string();
            (connection.xlib().XFree)(text.value.cast());
            (!value.is_empty()).then_some(value)
        } else {
            None
        }
    }
}

fn window_pid(connection: &Connection, window: xlib::Window) -> Option<u32> {
    connection
        .atom(NET_WM_PID)
        .and_then(|atom| connection.property(window, atom))
        .and_then(|bytes| bytes.as_chunks::<4>().0.first().map(|word| u32::from_le_bytes(*word)))
}

/// Where a source's pictures come from: the drawable to read and its region.
struct Region {
    drawable: xlib::Drawable,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

fn region(connection: &Connection, id: SourceId) -> Result<Region, &'static str> {
    match id {
        SourceId::Display(id) => monitors(connection)?
            .into_iter()
            .find(|(source, ..)| matches!(source, SourceId::Display(got) if *got == id))
            .map(|(_, _, x, y, width, height)| Region { drawable: connection.root, x, y, width, height })
            .ok_or(NOT_FOUND),
        SourceId::Window(id) => {
            // SAFETY: The attributes of a live window.
            let mut attributes: xlib::XWindowAttributes = unsafe { std::mem::zeroed() };
            // SAFETY: As above.
            let status = unsafe { (connection.xlib().XGetWindowAttributes)(connection.display, id, &mut attributes) };
            if status == 0 || attributes.width < 2 || attributes.height < 2 {
                return Err(NOT_FOUND);
            }
            if attributes.map_state != xlib::IsViewable {
                return Err(GONE);
            }
            // The window's own x/y are against its parent; sharing needs its
            // place on the root (the window keeps that region even when
            // partially off screen, where the picture then has no content).
            let (mut x, mut y) = (attributes.x, attributes.y);
            // SAFETY: Coordinates of a live window against the root.
            unsafe {
                let mut child: xlib::Window = 0;
                (connection.xlib().XTranslateCoordinates)(
                    connection.display, id, connection.root, 0, 0, &mut x, &mut y, &mut child,
                );
            }
            Ok(Region {
                drawable: id,
                x,
                y,
                width: attributes.width as u32,
                height: attributes.height as u32,
            })
        }
        SourceId::Camera(_) => Err(NOT_FOUND),
    }
}

/// Monitors first, then windows (blocking, a few milliseconds).
pub(crate) fn sources() -> Result<Vec<NativeSource>, &'static str> {
    let connection = Connection::open()?;
    let mut out = Vec::new();
    for (id, name, ..) in monitors(&connection)? {
        out.push(NativeSource { id, name });
    }
    for (id, name, _) in windows(&connection) {
        out.push(NativeSource { id, name });
    }
    Ok(out)
}

/// The source's current native size (blocking: opens its own connection).
pub(crate) fn source_size(id: SourceId) -> Result<(u32, u32), &'static str> {
    let connection = Connection::open()?;
    let region = region(&connection, id)?;
    Ok((region.width, region.height))
}

/// One still of a source at its native size, as BGRA (blocking: opens its own
/// connection and reads one picture through XGetImage).
pub(crate) fn thumbnail(id: SourceId) -> Option<RawFrame> {
    let connection = Connection::open().ok()?;
    let region = region(&connection, id).ok()?;
    let picture = grab(&connection, &region)?;
    let frame = RawFrame {
        width: picture.width as u32,
        height: picture.height as u32,
        stride: picture.stride,
        data: picture.bytes().to_vec(),
    };
    // SAFETY: The picture XGetImage returned, whose bytes were copied out.
    unsafe { (connection.xlib().XDestroyImage)(picture.image) };
    Some(frame)
}

/// One picture read from a source, in the layout the pictures have everywhere
/// in the encoder (32-bit BGRA, top-down).
struct Picture {
    width: i32,
    height: i32,
    stride: usize,
    planes: *const u8,
    /// How many bytes `planes` holds (the stride x height the server gave).
    planes_len: usize,
    image: *mut XImage,
}

/// Read one picture of the region: XShmGetImage where it is attached,
/// XGetImage otherwise. `None` when the source could not be read.
fn grab(connection: &Connection, region: &Region) -> Option<Picture> {
    // SAFETY: One picture of a live source; the image is freed by the caller
    // (XDestroyImage), whose data either points into it or into the segment.
    unsafe {
        let pointer = (connection.xlib().XGetImage)(
            connection.display,
            region.drawable,
            region.x,
            region.y,
            region.width,
            region.height,
            ALL_PLANES,
            xlib::ZPixmap,
        );
        checked_image(pointer)
    }
}

/// Check an XImage's layout and expose its planes as BGRA bytes. `None` when
/// the server delivered something the encoder cannot take (an 8-bit or BGR
/// visual, a big-endian server).
///
/// # Safety
/// `image` is a live XImage (from XGetImage or XShmCreateImage).
unsafe fn checked_image(image: *mut XImage) -> Option<Picture> {
    // SAFETY: Fields of a live XImage.
    unsafe {
        if image.is_null() {
            return None;
        }
        let (width, height, bytes_per_line, bits_per_pixel, byte_order) = (
            (*image).width,
            (*image).height,
            (*image).bytes_per_line,
            (*image).bits_per_pixel,
            (*image).byte_order,
        );
        let (red, green, blue) = ((*image).red_mask, (*image).green_mask, (*image).blue_mask);
        let data = (*image).data.cast_const().cast::<u8>();
        if width < 2
            || height < 2
            || bits_per_pixel != 32
            || byte_order != xlib::LSBFirst
            || red != 0xff0000
            || green != 0xff00
            || blue != 0xff
            || bytes_per_line <= 0
        {
            return None;
        }
        let planes = data;
        let planes_len = bytes_per_line as usize * height as usize;
        Some(Picture { width, height, stride: bytes_per_line as usize, planes, planes_len, image })
    }
}

impl Picture {
    /// The picture's planes as bytes (only while the image is alive).
    fn bytes(&self) -> &[u8] {
        // SAFETY: The planes the X server filled, alive until XDestroyImage.
        unsafe { std::slice::from_raw_parts(self.planes, self.planes_len) }
    }
}

/// A running capture. Dropping it stops the thread and frees the connection.
pub(crate) struct Capture {
    halt: Arc<AtomicBool>,
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.halt.store(true, Ordering::Release);
    }
}

pub(crate) struct Outputs {
    pub frames: SyncSender<RawFrame>,
    pub recycle: Receiver<Vec<u8>>,
    /// Set when the source stops delivering pictures.
    pub stop: Arc<AtomicBool>,
    /// A picture the encoder has not taken yet; newer ones are skipped meanwhile.
    pub pending: Arc<AtomicBool>,
    /// The worker's cancellation.
    pub cancel: Arc<AtomicBool>,
}

impl Capture {
    /// Start capturing. Returns once the connection is up (or failed to).
    pub(crate) fn start(settings: Settings, outputs: Outputs) -> Result<Self, &'static str> {
        let halt = Arc::new(AtomicBool::new(false));
        let stopping = halt.clone();
        let (opened_send, opened) = std::sync::mpsc::sync_channel::<Result<(), &'static str>>(1);
        std::thread::Builder::new()
            .name("rustcord-screen".into())
            .spawn(move || {
                let ended = read_loop(settings, &outputs, &stopping, opened_send);
                if let Err(error) = ended {
                    log::warn!("voice screen: {error}");
                    if !stopping.load(Ordering::Acquire) {
                        outputs.stop.store(true, Ordering::Release);
                    }
                }
            })
            .map_err(|_| UNAVAILABLE)?;
        opened
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| UNAVAILABLE)??;
        Ok(Self { halt })
    }
}

/// Open the source and read pictures until the worker stops or cancels. Returns
/// how it ended: `Ok(())` when stopping or cancelled, or the reason.
fn read_loop(
    settings: Settings,
    outputs: &Outputs,
    stopping: &Arc<AtomicBool>,
    opened: std::sync::mpsc::SyncSender<Result<(), &'static str>>,
) -> Result<(), &'static str> {
    let Outputs { frames, recycle, stop, pending, cancel } = outputs;
    let _ = stop;
    let connection = match Connection::open() {
        Ok(connection) => connection,
        Err(error) => {
            let _ = opened.send(Err(error));
            return Err(error);
        }
    };
    // The drawable, its region, and (where the server has the extension) an
    // attached shared-memory image to read into.
    let setup = match attach(&connection, settings.source) {
        Ok(setup) => {
            let _ = opened.send(Ok(()));
            setup
        }
        Err(error) => {
            let _ = opened.send(Err(error));
            return Err(error);
        }
    };
    let interval = Duration::from_secs_f64(1.0 / f64::from(settings.fps.max(1)));
    let ended = read_pictures(
        &connection, &setup, interval, frames, recycle, pending, cancel, stopping,
    );
    // SAFETY: Detaching and freeing what `attach` created.
    unsafe {
        if let Reader::Shared { image, shminfo } = &setup.reader {
            // (The reader only exists in this arm when the attach succeeded.)
            (connection.libraries.ext.XShmDetach)(connection.display, shminfo.as_ref() as *const XShmSegmentInfo as *mut XShmSegmentInfo);
            if !image.is_null() {
                (connection.xlib().XDestroyImage)(*image);
            }
            if !shminfo.shmaddr.is_null() {
                libc::shmdt(shminfo.shmaddr.cast());
            }
        }
    }
    ended
}

/// The picture reader for one source: an XShm-attached image where the
/// extension is there, plain XGetImage otherwise.
enum Reader {
    /// The segment info is boxed because `XShmCreateImage` stores a pointer
    /// into it (`obdata`) that `XShmGetImage` reads back: the structure must
    /// keep its address from creation to detach, which a Rust `move` would
    /// not give it.
    Shared { image: *mut XImage, shminfo: Box<XShmSegmentInfo> },
    Plain,
}

struct Setup {
    region: Region,
    reader: Reader,
}

/// Decide the region and set up shared memory for it (best effort: a plain
/// connection works wherever the extension is missing).
fn attach(connection: &Connection, source: SourceId) -> Result<Setup, &'static str> {
    let region = region(connection, source)?;
    // A 32-bit BGRA picture: nearly every desktop's. An exotic depth (8/16-bit,
    // BGR ordering) is reported, not captured wrong.
    // SAFETY: Attributes of the drawable being read.
    let mut attributes: xlib::XWindowAttributes = unsafe { std::mem::zeroed() };
    // SAFETY: As above.
    let status = unsafe {
        (connection.xlib().XGetWindowAttributes)(connection.display, region.drawable, &mut attributes)
    };
    if status == 0 || !matches!(attributes.depth, 24 | 32) {
        return Err(UNSUPPORTED);
    }
    // SAFETY: XShm setup of this connection; errors come back synchronously
    // (XSync), where they only fail the setup, not the process.
    unsafe {
        if (connection.libraries.ext.XShmQueryExtension)(connection.display) == xlib::True {
            // The image comes first: the server picks the row stride, and the
            // segment has to hold `bytes_per_line * height`, which for padded
            // rows is more than the `width * height * 4` minimum.
            let mut attributes: xlib::XWindowAttributes = std::mem::zeroed();
            let known = (connection.xlib().XGetWindowAttributes)(
                connection.display,
                region.drawable,
                &mut attributes,
            ) != 0;
            let mut shminfo = Box::new(std::mem::zeroed::<XShmSegmentInfo>());
            let image = (connection.libraries.ext.XShmCreateImage)(
                connection.display,
                (connection.xlib().XDefaultVisual)(connection.display, connection.screen),
                if known { attributes.depth.max(24) as _ } else { 24 },
                xlib::ZPixmap,
                std::ptr::null_mut(),
                shminfo.as_mut(),
                region.width,
                region.height,
            );
            if !image.is_null() {
                let bytes = (*image).bytes_per_line as usize * (*image).height as usize;
                shminfo.shmid = libc::shmget(libc::IPC_PRIVATE, bytes, libc::IPC_CREAT | 0o600);
                if shminfo.shmid >= 0 {
                    shminfo.shmaddr = libc::shmat(shminfo.shmid, std::ptr::null(), 0).cast();
                    if shminfo.shmaddr as isize != -1 {
                        // Marked for removal right away: `shmdt` below is then
                        // its last owner and the kernel frees it.
                        let _ = libc::shmctl(shminfo.shmid, libc::IPC_RMID, std::ptr::null_mut());
                        shminfo.readOnly = xlib::False;
                        (*image).data = shminfo.shmaddr;
                        if (connection.libraries.ext.XShmAttach)(connection.display, shminfo.as_mut()) == xlib::True {
                            (connection.xlib().XSync)(connection.display, xlib::False);
                            return Ok(Setup { region, reader: Reader::Shared { image, shminfo } });
                        }
                    } else {
                        let _ = libc::shmctl(shminfo.shmid, libc::IPC_RMID, std::ptr::null_mut());
                    }
                }
                (connection.xlib().XDestroyImage)(image);
            }
        }
    }
    Ok(Setup { region, reader: Reader::Plain })
}

#[allow(clippy::too_many_arguments)]
fn read_pictures(
    connection: &Connection,
    setup: &Setup,
    interval: Duration,
    frames: &SyncSender<RawFrame>,
    recycle: &Receiver<Vec<u8>>,
    pending: &Arc<AtomicBool>,
    cancel: &Arc<AtomicBool>,
    stopping: &Arc<AtomicBool>,
) -> Result<(), &'static str> {
    let mut next_frame = Instant::now();
    let mut last: Option<Vec<u8>> = None;
    let mut failures = 0u32;
    while !stopping.load(Ordering::Acquire) && !cancel.load(Ordering::Acquire) {
        // Paced on an accumulating schedule with a little tolerance (the same
        // scheme the encoder runs on): timer jitter must not skip every frame.
        if Instant::now() + Duration::from_millis(2) < next_frame {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        next_frame = (next_frame + interval).max(Instant::now() + interval / 2);
        let Some(picture) = read_one(connection, setup) else {
            // One failed read (a window being moved, a transient BadMatch) is
            // tolerated; a second of them means the source is gone.
            failures += 1;
            if failures >= (1000 / interval.as_millis().max(1)).max(1) as u32 {
                return Err(GONE);
            }
            continue;
        };
        failures = 0;
        // Identical desktops stay unencoded (the encoder keeps the latest
        // snapshot for keyframe requests): compare before copying.
        if last.as_ref().is_some_and(|previous| previous.as_slice() == picture.bytes()) {
            continue;
        }
        if pending.swap(true, Ordering::AcqRel) {
            continue;
        }
        let mut data = recycle.try_recv().unwrap_or_default();
        data.resize(picture.stride * picture.height as usize, 0);
        copy_rows(&picture, &mut data);
        last = Some(data.clone());
        let frame = RawFrame {
            width: picture.width as u32,
            height: picture.height as u32,
            stride: picture.stride,
            data,
        };
        match frames.try_send(frame) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => pending.store(false, Ordering::Release),
            Err(TrySendError::Disconnected(_)) => break,
        }
    }
    Ok(())
}

/// One picture from the reader, checked for a layout the encoder can take.
fn read_one(connection: &Connection, setup: &Setup) -> Option<Picture> {
    // SAFETY: Reading the region into the attached image, or asking the server
    // for a fresh one; each returns its failure as a value, not an exit.
    unsafe {
        match &setup.reader {
            Reader::Shared { image, .. } => {
                let status = (connection.libraries.ext.XShmGetImage)(
                    connection.display,
                    setup.region.drawable,
                    *image,
                    setup.region.x,
                    setup.region.y,
                    u32::MAX,
                );
                static ONCE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                let seen = ONCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if seen < 3 {
                    let i = unsafe { &**image };
                    let shminfo = match &setup.reader { Reader::Shared { shminfo, .. } => shminfo, _ => unreachable!() };
                                }
                if status != xlib::True {
                    return None;
                }
                checked_image(*image)
            }
            Reader::Plain => grab(connection, &setup.region),
        }
    }
}

/// Rows of one XImage into a packed BGRA buffer (the row padding is dropped).
fn copy_rows(picture: &Picture, data: &mut [u8]) {
    let row = picture.width as usize * 4;
    for (target, source) in data
        .chunks_exact_mut(picture.stride)
        .zip(picture.bytes().chunks_exact(picture.stride))
        .take(picture.height as usize)
    {
        target[..row].copy_from_slice(&source[..row]);
    }
}

/// FNV-1a, the source ids' hash (never zero, which is "no source").
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
        })
        .max(1)
}

