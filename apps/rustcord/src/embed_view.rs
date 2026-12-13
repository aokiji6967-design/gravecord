//! Third-party players inside embeds: YouTube, Twitch, Vimeo, SoundCloud,
//! TikTok, Spotify, Apple Music… Discord shows these as the provider's own
//! `<iframe>` once you press play; there is no other way to play them, so
//! RustCord does the same in a small child webview (WebView2 on Windows) that
//! sits exactly over the embed's media box. Everything around it stays native.
//!
//! The webview only ever shows a tiny wrapper page holding the iframe (same
//! sandbox as Discord's): top-level navigation is locked to that page, popups
//! open in your browser instead, and downloads are refused. One player exists
//! at a time and only after a click, so nothing is loaded for embeds you
//! merely scroll past.
//!
//! That page is served over a loopback HTTP server, not a custom scheme: a
//! `rustcord://` page sends the provider's iframe no `Referer` at all, and
//! YouTube refuses such embeds with "Video player configuration error"
//! (Error 153). `http://127.0.0.1:<port>/` sends a real referrer, as Discord's
//! own `discord.com` page does.

use discord::model::Id;
use eframe::egui;
use std::sync::mpsc::{sync_channel, Receiver};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::raw_window_handle::HasWindowHandle;
use wry::{WebContext, WebView, WebViewBuilder};

/// The wrapper page's host, as Twitch wants it named (`parent=`), and the
/// address the local page server binds to. Kept as a constant so the Twitch
/// address and the page agree.
pub const PARENT_HOST: &str = "127.0.0.1";
/// How long a webview nobody plays in is kept (hidden) for the next play:
/// building one is the slow part of starting a player, but it holds memory.
pub const KEEP_WARM: Duration = Duration::from_secs(120);

/// What the chat asked to play: (message, embed index).
pub type Key = (Id, usize);

pub enum Event {
    /// The player went full screen (or left it).
    Fullscreen(bool),
    /// A link the player wanted to open in a new window.
    Open(String),
    /// The wrapper page finished loading.
    Loaded,
}

pub struct EmbedView {
    view: WebView,
    _context: Box<WebContext>,
    /// The page the local server serves: swapped for every player, so one
    /// webview is reused instead of building a new one per play.
    html: Arc<Mutex<String>>,
    /// The page's address (`http://127.0.0.1:<port>/`).
    url: String,
    /// Page loads so far (each gets its own address, so none is cached).
    loads: u32,
    /// What is playing and in which channel; `None` while the webview only
    /// waits (hidden, on a blank page) for the next play.
    pub playing: Option<(Key, Id)>,
    idle_since: Instant,
    events: Receiver<Event>,
    pub fullscreen: bool,
    visible: bool,
    /// Whether the current page has finished loading. The webview stays
    /// hidden until then, so the poster's picture shows instead of the
    /// (black) page that is still loading.
    loaded: bool,
    load_started: Instant,
    /// Last bounds + visible region applied (to skip no-op updates).
    placed: Option<([i32; 4], Option<[i32; 4]>)>,
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Spotify's player loads paused. The click that opened it was the "play"
/// click (in Discord it lands on the player's own button), so once the
/// player says it's ready it is told to play: its embed protocol, the one
/// Spotify's iFrame API speaks (`{type: "ready"}` in, `{command: "play"}` out).
const SPOTIFY_AUTOPLAY: &str = "const f=document.getElementById('f'),sp='https://open.spotify.com';let played=false;window.addEventListener('message',e=>{if(e.source!==f.contentWindow||e.origin!==sp||!e.data||e.data.type!=='ready')return;f.contentWindow.postMessage({command:'load_complete_ack'},sp);if(!played){played=true;f.contentWindow.postMessage({command:'play'},sp);}});";

fn page(src: &str, bg: egui::Color32) -> String {
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><style>html,body{{margin:0;height:100%;background:rgb({},{},{});overflow:hidden}}iframe{{position:absolute;border:0;left:0;top:0;width:100vw;height:100vh}}</style></head><body><iframe id="f" src="{}" allow="autoplay; fullscreen; encrypted-media; clipboard-write; picture-in-picture" allowfullscreen sandbox="allow-forms allow-modals allow-popups allow-popups-to-escape-sandbox allow-same-origin allow-scripts allow-presentation"></iframe><script>document.addEventListener('fullscreenchange',()=>window.ipc.postMessage(document.fullscreenElement?'fs1':'fs0'));{SPOTIFY_AUTOPLAY}</script></body></html>"#,
        bg.r(),
        bg.g(),
        bg.b(),
        esc(src)
    )
}

/// The page of a webview that plays nothing: dark and empty, with the
/// connections to the usual providers opened ahead of the click.
fn blank() -> String {
    r#"<!doctype html><html><head><meta charset="utf-8"><link rel="preconnect" href="https://www.youtube.com"><link rel="preconnect" href="https://i.ytimg.com"><link rel="preconnect" href="https://open.spotify.com"><style>html,body{margin:0;height:100%;background:#000}</style></head><body></body></html>"#.to_string()
}

fn physical(rect: egui::Rect, ppp: f32) -> [i32; 4] {
    [(rect.left() * ppp).round() as i32, (rect.top() * ppp).round() as i32, (rect.width() * ppp).round() as i32, (rect.height() * ppp).round() as i32]
}

/// The webview's bounds for a player box, and the part of it inside `clip`
/// in the webview's own pixels (`None`: all of it shows).
fn geometry(rect: egui::Rect, clip: egui::Rect, ppp: f32) -> ([i32; 4], Option<[i32; 4]>) {
    let (b, v) = (physical(rect, ppp), rect.intersect(clip));
    let px = |p: f32, origin: i32, size: i32| ((p * ppp).round() as i32 - origin).clamp(0, size);
    let region = [px(v.left(), b[0], b[2]), px(v.top(), b[1], b[3]), px(v.right(), b[0], b[2]), px(v.bottom(), b[1], b[3])];
    (b, (region != [0, 0, b[2], b[3]]).then_some(region))
}

pub fn is_web(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
}

/// Is `url` the wrapper page itself (or its blank state)? Compared against the
/// page's own address and nothing else, so a look-alike can't pass.
fn is_our_page(base: &str, url: &str) -> bool {
    url == "about:blank" || url == base || url.strip_prefix(base).is_some_and(|rest| rest.is_empty() || rest.starts_with('?'))
}

/// May `url` load in the player webview at all? Our wrapper page, and the
/// known providers' players as the wrapper's iframe — nothing else. wry's
/// navigation handler is told only the address, never whether this is the
/// main frame, so letting just our page through would cancel the iframe
/// itself and leave the wrapper's black page over the chat forever. A
/// player address as the top-level document would still only show that
/// player, with popups and downloads refused as before.
fn allowed_navigation(base: &str, url: &str) -> bool {
    if is_our_page(base, url) {
        return true;
    }
    let Ok(u) = url::Url::parse(url) else { return false };
    if u.scheme() != "https" {
        return false;
    }
    let host = u.host_str().unwrap_or("").to_ascii_lowercase();
    PLAYERS.contains(&host.as_str()) || host == "open.spotify.com" || host == "embed.music.apple.com"
}

/// Is `url` from the wrapper page's own origin? For what the page reports
/// about itself (player events), which some platforms name without the port.
fn is_our_origin(base: &str, url: &str) -> bool {
    if is_our_page(base, url) {
        return true;
    }
    match (url::Url::parse(base), url::Url::parse(url)) {
        (Ok(b), Ok(u)) => u.host_str() == b.host_str() && (u.port().is_none() || u.port() == b.port()),
        _ => false,
    }
}

/// The one local page server: it hands the wrapper page (the one the current
/// player swapped in) to the webview. Started on first use, loopback only, and
/// alive for as long as RustCord is.
struct Site {
    /// `http://127.0.0.1:<port>/` — the page the webview loads.
    url: String,
    /// The page to serve; `load` swaps it for every player.
    page: Arc<Mutex<String>>,
}

fn site() -> Result<&'static Site, String> {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    static SITE: OnceLock<Result<Site, String>> = OnceLock::new();
    SITE.get_or_init(|| {
        let listener = TcpListener::bind((PARENT_HOST, 0)).map_err(|e| format!("couldn't start the player page: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let page = Arc::new(Mutex::new(String::new()));
        let served = page.clone();
        std::thread::Builder::new()
            .name("rustcord-embed-page".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut s) = stream else { continue };
                    // The request head ends at the first blank line; nothing
                    // else about it matters (every path is the page).
                    let mut head = Vec::new();
                    let mut buf = [0u8; 1024];
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        match s.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => head.extend_from_slice(&buf[..n]),
                        }
                    }
                    let request = String::from_utf8_lossy(&head);
                    let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let body = if path.starts_with("/favicon") {
                        Vec::new()
                    } else {
                        served.lock().unwrap_or_else(|e| e.into_inner()).clone().into_bytes()
                    };
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = s.write_all(head.as_bytes());
                    let _ = s.write_all(&body);
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Site { url: format!("http://{PARENT_HOST}:{port}/"), page })
    })
    .as_ref()
    .map_err(|e| e.clone())
}

impl EmbedView {
    /// A hidden webview showing `html`, at `b` (physical pixels).
    fn create(parent: &impl HasWindowHandle, page_html: String, bg: egui::Color32, b: [i32; 4]) -> Result<Self, String> {
        #[cfg(target_os = "linux")]
        crate::linux::web_pages_available()?;
        let (send, events) = sync_channel(8);
        let send_popup = send.clone();
        let site = site()?;
        let html = site.page.clone();
        *html.lock().unwrap_or_else(|e| e.into_inner()) = page_html;
        let url = site.url.clone();
        // Its own profile folder: players keep their cookies (a Spotify or
        // YouTube sign-in) apart from everything else.
        let dir = crate::paths::cache_dir().map(|d| d.join("embed-player"));
        let mut context = Box::new(WebContext::new(dir));
        let nav = url.clone();
        let gate = url.clone();
        let load_gate = url.clone();
        let send_load = send.clone();
        let builder = WebViewBuilder::new_with_web_context(&mut context)
            .with_url(&url)
            .with_autoplay(true)
            .with_devtools(false)
            // Shown by `place`. It may be made on a mere hover, which mustn't
            // take the keyboard away from the chat.
            .with_visible(false)
            .with_focused(false)
            .with_background_color((bg.r(), bg.g(), bg.b(), 255))
            // Only the wrapper page may be the top-level document, and the
            // provider's player may load as its iframe (see
            // `allowed_navigation`).
            .with_navigation_handler(move |url| allowed_navigation(&nav, &url))
            .with_on_page_load_handler(move |event, url| {
                if matches!(event, wry::PageLoadEvent::Finished) && is_our_page(&load_gate, &url) {
                    drop(send_load.try_send(Event::Loaded));
                }
            })
            .with_new_window_req_handler(move |url, _| {
                if is_web(&url) {
                    let _ = send_popup.try_send(Event::Open(url));
                }
                wry::NewWindowResponse::Deny
            })
            .with_download_started_handler(|_, _| false)
            .with_ipc_handler(move |request| {
                if !is_our_origin(&gate, &request.uri().to_string()) {
                    return;
                }
                match request.body().as_str() {
                    "fs1" => drop(send.try_send(Event::Fullscreen(true))),
                    "fs0" => drop(send.try_send(Event::Fullscreen(false))),
                    _ => {}
                }
            })
            .with_bounds(wry::Rect { position: PhysicalPosition::new(b[0], b[1]).into(), size: PhysicalSize::new(b[2].max(1) as u32, b[3].max(1) as u32).into() });
        let view = builder.build_as_child(parent).map_err(|e| crate::i18n::trf("Couldn't open the player: {e}", &[("e", &e)]))?;
        // On Linux (wry/WebKitGTK on X11) it starts hidden, but its
        // initial hide lands before the child X11 window is attached, so
        // the blank 640x360 page stays mapped at the top-left over the
        // chat. Hide it again now that it exists, and park it at 1x1:
        // neither the visibility flag nor the creation bounds can be
        // trusted to keep it off screen.
        let _ = view.set_visible(false);
        let _ = view.set_bounds(wry::Rect { position: PhysicalPosition::new(0, 0).into(), size: PhysicalSize::new(1, 1).into() });
        Ok(Self { view, _context: context, html, url, loads: 0, playing: None, idle_since: Instant::now(), events, fullscreen: false, visible: false, loaded: false, load_started: Instant::now(), placed: None })
    }

    /// A hidden webview on the blank page, made ahead of a likely click.
    pub fn warm(parent: &impl HasWindowHandle) -> Result<Self, String> {
        Self::create(parent, blank(), egui::Color32::BLACK, [0, 0, 640, 360])
    }

    /// Open a player for `src` (an https iframe URL), to be put over `rect`.
    pub fn open(parent: &impl HasWindowHandle, key: Key, channel: Id, src: &str, bg: egui::Color32, rect: egui::Rect, ppp: f32) -> Result<Self, String> {
        if !src.starts_with("https://") {
            return Err("This player's address isn't secure (https).".into());
        }
        let mut v = Self::create(parent, page(src, bg), bg, physical(rect, ppp))?;
        v.playing = Some((key, channel));
        Ok(v)
    }

    /// Play `src` in this (kept) webview instead of whatever it showed.
    pub fn play(&mut self, key: Key, channel: Id, src: &str, bg: egui::Color32) -> Result<(), String> {
        if !src.starts_with("https://") {
            return Err("This player's address isn't secure (https).".into());
        }
        let _ = self.view.set_background_color((bg.r(), bg.g(), bg.b(), 255));
        self.load(page(src, bg));
        self.playing = Some((key, channel));
        Ok(())
    }

    /// Stop playing: back to the blank page (so the sound stops) and hidden,
    /// but kept for the next play.
    pub fn stop(&mut self) {
        if self.playing.take().is_some() {
            self.load(blank());
            self.idle_since = Instant::now();
        }
        self.hide();
    }

    /// How long nothing has been playing (`None` while something is).
    pub fn idle(&self) -> Option<Duration> {
        self.playing.is_none().then(|| self.idle_since.elapsed())
    }

    fn load(&mut self, html: String) {
        *self.html.lock().unwrap_or_else(|e| e.into_inner()) = html;
        self.loads += 1;
        self.fullscreen = false;
        self.loaded = false;
        self.load_started = Instant::now();
        // Hide while the new page loads: the old (black) page staying up
        // would cover the embed's poster until the player paints.
        self.hide();
        let _ = self.view.load_url(&format!("{}?n={}", self.url, self.loads));
    }

    /// What the player reported since last frame.
    pub fn poll(&mut self) -> Vec<Event> {
        let events: Vec<Event> = self.events.try_iter().collect();
        for e in &events {
            match e {
                Event::Fullscreen(on) => {
                    self.fullscreen = *on && self.playing.is_some();
                    self.placed = None;
                }
                Event::Loaded => {
                    self.loaded = true;
                    self.placed = None;
                }
                Event::Open(_) => {}
            }
        }
        events
    }

    pub fn hide(&mut self) {
        if self.visible || self.playing.is_none() {
            self.visible = false;
            self.placed = None;
            let _ = self.view.set_visible(false);
            // Off the box as well: a platform that ignores `set_visible` would
            // otherwise leave the player's (black) page over the chat.
            let _ = self.view.set_bounds(wry::Rect { position: PhysicalPosition::new(0, 0).into(), size: PhysicalSize::new(1, 1).into() });
        }
    }

    /// Does any of a player box at `rect` show inside `clip`?
    pub fn in_view(rect: egui::Rect, clip: egui::Rect) -> bool {
        let vis = rect.intersect(clip);
        vis.width() >= 2.0 && vis.height() >= 2.0
    }

    /// Would `place` with these have anything to do?
    pub fn misplaced(&self, rect: egui::Rect, clip: egui::Rect, ppp: f32) -> bool {
        !self.visible || self.placed != Some(geometry(rect, clip, ppp))
    }

    /// Put the player over `rect`, showing only the part inside `clip` (the
    /// chat's visible area). The webview always keeps the box's full size and
    /// is cut off with a window region: resizing it (and shifting the page
    /// inside to make up for it) lags behind the scrolling chat.
    pub fn place(&mut self, rect: egui::Rect, clip: egui::Rect, ppp: f32) {
        if !Self::in_view(rect, clip) {
            return self.hide();
        }
        let (bounds, region) = geometry(rect, clip, ppp);
        if self.placed.map(|p| p.1) != Some(region) {
            self.set_region(region);
        }
        if self.placed.map(|p| p.0) != Some(bounds) {
            let _ = self.view.set_bounds(wry::Rect {
                position: PhysicalPosition::new(bounds[0], bounds[1]).into(),
                size: PhysicalSize::new(bounds[2].max(1) as u32, bounds[3].max(1) as u32).into(),
            });
        }
        self.placed = Some((bounds, region));
        if !self.visible {
            // Show the page only once it has loaded: before that it is the
            // wrapper's black background (or the previous page), and the
            // poster's picture under it is what should be seen. A page that
            // never reports done still shows after a few seconds rather
            // than never.
            if !self.loaded && self.load_started.elapsed() <= Duration::from_secs(3) {
                return;
            }
            self.loaded = true;
            self.visible = true;
            let _ = self.view.set_visible(true);
        }
    }

    /// Show only `region` (left, top, right, bottom in the webview's own
    /// pixels) of the webview's window; all of it with `None`.
    #[cfg(windows)]
    fn set_region(&self, region: Option<[i32; 4]>) {
        use windows_sys::Win32::Graphics::Gdi::{CreateRectRgn, SetWindowRgn};
        use wry::WebViewExtWindows;
        // SAFETY: the window is `self.view`'s own; Windows takes over the
        // region handle.
        unsafe {
            let rgn = match region {
                Some([l, t, r, b]) => CreateRectRgn(l, t, r, b),
                None => std::ptr::null_mut(),
            };
            SetWindowRgn(self.view.hwnd().0 as _, rgn, 1);
        }
    }

    #[cfg(not(windows))]
    fn set_region(&self, _region: Option<[i32; 4]>) {}
}

/// The hosts whose players open in RustCord, as in Discord. An embed's video
/// address comes from the page that was linked, so any other is opened in the
/// browser instead of being loaded into the player's web view.
const PLAYERS: &[&str] = &[
    "www.youtube.com",
    "youtube.com",
    "www.youtube-nocookie.com",
    "player.twitch.tv",
    "clips.twitch.tv",
    "www.tiktok.com",
    "w.soundcloud.com",
    "player.vimeo.com",
    "streamable.com",
];

/// The iframe address for an embed's video, with the provider's parameters
/// the way Discord adds them (autoplay; Twitch's `parent`). None for a
/// player that isn't one of [`PLAYERS`].
pub fn player_src(provider: Option<&str>, video_url: &str) -> Option<String> {
    let mut u = url::Url::parse(video_url).ok()?;
    if u.scheme() != "https" {
        return None;
    }
    let host = u.host_str().unwrap_or("").to_ascii_lowercase();
    if !PLAYERS.contains(&host.as_str()) {
        return None;
    }
    let set = |u: &mut url::Url, add: &[(&str, &str)], strip: &[&str]| {
        let kept: Vec<(String, String)> =
            u.query_pairs().filter(|(k, _)| !strip.contains(&k.as_ref()) && !add.iter().any(|(a, _)| a == k)).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
        let mut q = u.query_pairs_mut();
        q.clear();
        for (k, v) in &kept {
            q.append_pair(k, v);
        }
        for (k, v) in add {
            q.append_pair(k, v);
        }
    };
    if provider == Some("YouTube") || host == "www.youtube.com" {
        set(&mut u, &[("autoplay", "1"), ("auto_play", "1")], &[]);
    } else if provider == Some("Twitch") || host.ends_with("twitch.tv") {
        set(&mut u, &[("parent", PARENT_HOST), ("autoplay", "true")], &["parent"]);
    } else if provider == Some("TikTok") || host == "www.tiktok.com" {
        set(&mut u, &[("utm_source", "discord.gg"), ("autoplay", "1")], &[]);
    } else if host == "w.soundcloud.com" {
        set(&mut u, &[("auto_play", "true")], &[]);
    } else if host == "player.vimeo.com" {
        set(&mut u, &[("autoplay", "1")], &[]);
    }
    Some(u.to_string())
}

/// Spotify's embed for a link (`open.spotify.com/track/…`): (iframe URL,
/// height), with Discord's heights per kind.
pub fn spotify_embed(link: &str) -> Option<(String, f32)> {
    let cleaned = link.split("/intl-").enumerate().map(|(i, p)| if i == 0 { p.to_string() } else { p.split_once('/').map(|(_, r)| format!("/{r}")).unwrap_or_default() }).collect::<String>();
    let u = url::Url::parse(&cleaned).ok()?;
    if u.host_str() != Some("open.spotify.com") {
        return None;
    }
    let parts: Vec<&str> = u.path().split('/').filter(|p| !p.is_empty()).collect();
    let (kind, id) = match parts.as_slice() {
        ["user", _, "playlist", id, ..] => ("playlist", *id),
        [kind, id, ..] => (*kind, *id),
        _ => return None,
    };
    let height = match kind {
        "track" => 80.0,
        "episode" | "show" => 232.0,
        "album" | "artist" | "playlist" => 352.0,
        _ => return None,
    };
    if !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    Some((format!("https://open.spotify.com/embed/{kind}/{id}?utm_source=discord&utm_medium=desktop"), height))
}

/// Apple Music's embed for a link: (iframe URL, height), as Discord sizes
/// them (a song 175, a music video 371, anything else 450).
pub fn apple_music_embed(link: &str) -> Option<(String, f32)> {
    let u = url::Url::parse(link).ok()?;
    if u.host_str() != Some("music.apple.com") {
        return None;
    }
    let path = u.path().trim_start_matches('/');
    let parts: Vec<&str> = path.split('/').collect();
    let has_region = parts.first().is_some_and(|p| (p.len() == 2 || p.len() == 5) && p.chars().all(|c| c.is_ascii_lowercase() || c == '-'));
    let mut kind = parts.get(if has_region { 1 } else { 0 }).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    let song = u.query_pairs().find(|(k, _)| k == "i").map(|(_, v)| v.into_owned());
    if song.is_some() {
        kind = "song".into();
    }
    let height = match kind.as_str() {
        "song" => 175.0,
        "music-video" => 371.0,
        _ => 450.0,
    };
    let mut out = url::Url::parse(&format!("https://embed.music.apple.com/{path}")).ok()?;
    out.query_pairs_mut().append_pair("theme", "dark").append_pair("i", song.as_deref().unwrap_or(""));
    Some((out.to_string(), height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn youtube_gets_autoplay() {
        let s = player_src(Some("YouTube"), "https://www.youtube.com/embed/dQw4w9WgXcQ").unwrap();
        assert_eq!(s, "https://www.youtube.com/embed/dQw4w9WgXcQ?autoplay=1&auto_play=1");
    }

    #[test]
    fn twitch_parent_is_replaced() {
        let s = player_src(Some("Twitch"), "https://player.twitch.tv/?channel=x&parent=meta.tag").unwrap();
        assert_eq!(s, "https://player.twitch.tv/?channel=x&parent=127.0.0.1&autoplay=true");
    }

    #[test]
    fn only_the_page_we_serve_is_the_page_we_serve() {
        let base = "http://127.0.0.1:45123/";
        assert!(is_our_page(base, base));
        assert!(is_our_page(base, "http://127.0.0.1:45123/?n=3"));
        assert!(is_our_page(base, "about:blank"));
        for other in [
            "http://127.0.0.1:45123.example.com/?n=3",
            "http://127.0.0.1:45123@evil.com/",
            "http://127.0.0.1:45124/?n=3",
            "https://www.youtube.com/embed/x",
            "rustcord://localhost/",
        ] {
            assert!(!is_our_page(base, other), "{other}");
        }
    }

    #[test]
    fn provider_players_may_load_as_the_iframe() {
        let base = "http://127.0.0.1:45123/";
        // Our own page, as before.
        assert!(allowed_navigation(base, base) && allowed_navigation(base, "about:blank"));
        // The provider players the wrapper frames (and Spotify/Apple, whose
        // addresses don't go through `player_src`).
        for ok in [
            "https://www.youtube.com/embed/dQw4w9WgXcQ?autoplay=1",
            "https://youtube.com/embed/x",
            "https://www.youtube-nocookie.com/embed/x",
            "https://player.twitch.tv/?channel=x&parent=127.0.0.1",
            "https://open.spotify.com/embed/track/abc",
            "https://embed.music.apple.com/us/album/x",
        ] {
            assert!(allowed_navigation(base, ok), "{ok}");
        }
        for no in [
            "https://example.com/embed/x",
            "https://www.youtube.com.example.com/embed/x",
            "https://www.youtube.com@evil.com/embed/x",
            "http://www.youtube.com/embed/x",
            "https://player.twitch.tv.evil.com/",
        ] {
            assert!(!allowed_navigation(base, no), "{no}");
        }
    }

    #[test]
    fn http_players_are_refused() {
        assert!(player_src(None, "http://example.com/player").is_none());
        // Only known players, whatever the embed calls its provider.
        assert!(player_src(None, "https://example.com/player").is_none());
        assert!(player_src(Some("YouTube"), "https://www.youtube.com.example.com/embed/x").is_none());
        assert!(player_src(None, "https://player.vimeo.com/video/76979871").is_some());
    }

    #[test]
    fn spotify_kinds() {
        assert_eq!(spotify_embed("https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT?si=abc").unwrap(), ("https://open.spotify.com/embed/track/4cOdK2wGLETKBW3PvgPWqT?utm_source=discord&utm_medium=desktop".to_string(), 80.0));
        assert_eq!(spotify_embed("https://open.spotify.com/intl-de/album/abc123").unwrap().1, 352.0);
        assert_eq!(spotify_embed("https://open.spotify.com/user/x/playlist/abc123").unwrap().0, "https://open.spotify.com/embed/playlist/abc123?utm_source=discord&utm_medium=desktop");
        assert!(spotify_embed("https://example.com/track/abc").is_none());
    }

    #[test]
    fn apple_music_song() {
        let (url, h) = apple_music_embed("https://music.apple.com/us/album/never-gonna/1558533900?i=1558534271").unwrap();
        assert_eq!(h, 175.0);
        assert_eq!(url, "https://embed.music.apple.com/us/album/never-gonna/1558533900?theme=dark&i=1558534271");
        assert_eq!(apple_music_embed("https://music.apple.com/us/album/never-gonna/1558533900").unwrap().1, 450.0);
    }

    #[test]
    fn player_is_clipped_not_resized() {
        let rect = egui::Rect::from_min_size(egui::pos2(100.0, 50.0), egui::vec2(400.0, 225.0));
        let all = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 1000.0));
        assert_eq!(geometry(rect, all, 1.0), ([100, 50, 400, 225], None));
        // Scrolled half under the top of the chat: same bounds, the top cut off.
        let clip = egui::Rect::from_min_max(egui::pos2(0.0, 150.0), egui::pos2(1000.0, 1000.0));
        assert_eq!(geometry(rect, clip, 2.0), ([200, 100, 800, 450], Some([0, 200, 800, 450])));
        assert!(EmbedView::in_view(rect, clip));
        assert!(!EmbedView::in_view(rect, egui::Rect::from_min_max(egui::pos2(0.0, 300.0), egui::pos2(1000.0, 1000.0))));
    }

    #[test]
    fn pages() {
        let p = page("https://x.test/?a=1&b=\"2\"", egui::Color32::BLACK);
        assert!(p.contains("src=\"https://x.test/?a=1&amp;b=&quot;2&quot;\"") && !p.contains("__place"));
        assert!(p.contains("command:'play'") && !p.contains("{SPOTIFY_AUTOPLAY}"));
        assert!(blank().contains("preconnect") && !blank().contains("iframe"));
    }
}
