//! YouTube in a small window of its own, played natively instead of in the
//! browser webview: clicking a YouTube embed's play button asks the system
//! `yt-dlp` for direct stream addresses (audio and picture separately, the
//! way YouTube serves them), and the app's own video player streams those
//! natively — two decode threads instead of a whole browser engine holding
//! RAM over the chat.
//!
//! Clicking the pill's other half, embeds of other providers, and every
//! other path keep using the webview player unchanged; and if the native
//! path cannot start (no yt-dlp, an extraction failure), the caller falls
//! back to that webview player, so this is an alternative door into the
//! same embeds, never a replacement that can break them.
//!
//! The window is an egui viewport: a real, separate OS window that can be
//! moved and resized and left floating over the chat. It closes itself when
//! stopped from anywhere (its own ✕, the embed's pill, switching channels,
//! another player taking over).

use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, Rect, Sense};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Mutex, OnceLock};

/// What the click asked for: which embed, and the video to play.
pub struct TubeRequest {
    pub key: crate::embed_view::Key,
    pub channel: discord::model::Id,
    /// The watch page (`https://www.youtube.com/watch?v=…`) yt-dlp reads.
    pub watch: String,
    /// The embed's own address (what the webview would have played; also
    /// where the window's "open" goes, when there is one).
    pub embed: Option<String>,
    /// A title for the window, when the embed carries one.
    pub title: Option<String>,
}

/// The outcome of resolving one request, from the extraction thread.
pub enum TubeOutcome {
    /// Play this single (muxed) stream address natively.
    Native(String),
    /// Play picture and sound from two addresses (YouTube's usual split).
    NativePair { video: String, audio: String },
    /// The webview player should take it instead (no yt-dlp here).
    Webview,
    /// Extraction failed: `Some` is worth showing the user.
    Failed(Option<String>),
}

struct Job {
    rx: Receiver<TubeOutcome>,
    key: crate::embed_view::Key,
    channel: discord::model::Id,
    watch: String,
    embed: Option<String>,
    title: Option<String>,
}

/// The resolution currently running (one window at a time, like Discord's
/// one player). Kept in a static because the step that starts playback
/// runs in the app's update, away from the click that asked for it.
static JOB: OnceLock<Mutex<Option<Job>>> = OnceLock::new();

fn slot() -> &'static Mutex<Option<Job>> {
    JOB.get_or_init(|| Mutex::new(None))
}

/// Is a window's streams still being resolved?
pub fn active() -> bool {
    slot().lock().map(|j| j.is_some()).unwrap_or(false)
}

/// Is a window still being resolved for `key`?
pub fn active_for(key: crate::embed_view::Key) -> bool {
    slot().lock().map(|j| j.as_ref().is_some_and(|j| j.key == key)).unwrap_or(false)
}

/// What the click asked for, once resolved (if anything is resolving):
/// (key, channel, watch page, embed address, title, outcome).
pub fn take_outcome() -> Option<(crate::embed_view::Key, discord::model::Id, String, Option<String>, Option<String>, TubeOutcome)> {
    let mut g = slot().lock().ok()?;
    let job = g.as_ref()?;
    match job.rx.try_recv() {
        Ok(out) => {
            let taking = g.take().expect("job present");
            Some((taking.key, taking.channel, taking.watch, taking.embed, taking.title, out))
        }
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => {
            let taking = g.take().expect("job present");
            Some((taking.key, taking.channel, taking.watch, taking.embed, taking.title, TubeOutcome::Failed(None)))
        }
    }
}

/// Ask for `req` to be played natively. Any resolution already running is
/// dropped: its thread finishes unused, and closing its window (if one
/// opened) is the caller's business.
pub fn start(req: TubeRequest) {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    {
        let mut g = slot().lock().unwrap_or_else(|e| e.into_inner());
        *g = Some(Job { rx, key: req.key, channel: req.channel, watch: req.watch.clone(), embed: req.embed.clone(), title: req.title.clone() });
    }
    let watch = req.watch;
    let _ = std::thread::Builder::new().name("rustcord-tube".into()).spawn(move || {
        let _ = tx.send(resolve(&watch));
    });
}

/// Stop whatever is resolving (the window, if any, is closed by the
/// caller, which owns the player).
pub fn cancel() {
    if let Ok(mut g) = slot().lock() {
        *g = None;
    }
}

/// A YouTube embed's watch page, when it is one: from the video address
/// (`…/embed/<id>`, `…/shorts/<id>`, a watch page) or, failing that, the
/// page that was linked (`e.url`). Ids are checked, not trusted: Discord
/// embeds carry other people's addresses.
pub fn youtube_watch(provider: Option<&str>, video_url: &str, page: Option<&str>) -> Option<String> {
    fn ok_id(id: &str) -> bool {
        (6..=20).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    }
    fn id_of(u: &url::Url) -> Option<String> {
        let host = u.host_str().unwrap_or("");
        let mut segs = u.path().split('/').filter(|s| !s.is_empty());
        let id: String = match host {
            "youtu.be" => segs.next()?.to_string(),
            "www.youtube.com" | "youtube.com" | "m.youtube.com" | "www.youtube-nocookie.com" | "youtube-nocookie.com" => {
                let first = segs.next()?;
                if first == "watch" {
                    u.query_pairs().find(|(k, _)| k == "v").map(|(_, v)| v.into_owned())?
                } else if matches!(first, "embed" | "shorts" | "live" | "v") {
                    segs.next()?.to_string()
                } else {
                    return None;
                }
            }
            _ => return None,
        };
        ok_id(&id).then_some(id)
    }
    // The video address first (it is the embed's own), then the linked page.
    for cand in [Some(video_url), page] {
        let Some(cand) = cand else { continue };
        let Ok(u) = url::Url::parse(cand) else { continue };
        if u.scheme() != "https" {
            continue;
        }
        let host = u.host_str().unwrap_or("");
        let is_yt_host = matches!(host, "www.youtube.com" | "youtube.com" | "m.youtube.com" | "www.youtube-nocookie.com" | "youtube-nocookie.com" | "youtu.be");
        if is_yt_host {
            if let Some(id) = id_of(&u) {
                return Some(format!("https://www.youtube.com/watch?v={id}"));
            }
        }
        // Not this candidate: try the next one (the video address may not
        // be YouTube while the page that was linked still is).
        let _ = provider;
    }
    None
}

static YTDLP: OnceLock<Option<String>> = OnceLock::new();

/// The `yt-dlp` executable, when there is one: `$YT_DLP`, the PATH, then
/// the usual package-manager spots. A missing one is a quiet fallback to
/// the webview player, not an error.
fn yt_dlp() -> Option<String> {
    YTDLP
        .get_or_init(|| {
            if let Ok(p) = std::env::var("YT_DLP") {
                if !p.trim().is_empty() {
                    return Some(p);
                }
            }
            let mut candidates: Vec<std::path::PathBuf> = vec![std::path::PathBuf::from("yt-dlp")];
            if let Some(home) = std::env::var_os("HOME") {
                let h = std::path::PathBuf::from(home);
                candidates.push(h.join(".local/bin/yt-dlp"));
            }
            if cfg!(target_os = "macos") {
                candidates.push("/opt/homebrew/bin/yt-dlp".into());
                candidates.push("/usr/local/bin/yt-dlp".into());
            }
            for c in candidates {
                if c.parent().is_none_or(|p| p.as_os_str().is_empty()) {
                    // A bare name is only usable if it resolves on the PATH.
                    if which_in_path(&c.to_string_lossy()).is_some() {
                        return Some(c.to_string_lossy().into_owned());
                    }
                } else if c.is_file() {
                    return Some(c.to_string_lossy().into_owned());
                }
            }
            None
        })
        .clone()
}

/// `name` on the PATH? (A tiny `which`, so a missing yt-dlp is a quiet
/// fallback and not a failed spawn.)
fn which_in_path(name: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let p = dir.join(name);
        if p.is_file() {
            return Some(p.to_string_lossy().into_owned());
        }
    }
    None
}

/// One YouTube search result, as `yt-dlp ytsearch` reports it. The
/// thumbnail is the well-known `i.ytimg.com` address for the id (the flat
/// search listing does not carry thumbnails; that address always exists),
/// loaded through the app's image cache — never a webview.
#[derive(Clone)]
pub struct SearchHit {
    pub id: String,
    pub title: String,
    pub duration: String,
    pub uploader: String,
}

impl SearchHit {
    pub fn watch(&self) -> String {
        format!("https://www.youtube.com/watch?v={}", self.id)
    }
    pub fn thumb(&self) -> String {
        format!("https://i.ytimg.com/vi/{}/mqdefault.jpg", self.id)
    }
}

/// What a finished search collected: the query it was for, and its hits.
pub struct SearchOutcome {
    pub query: String,
    pub hits: Vec<SearchHit>,
}

/// Ask yt-dlp for `query`'s videos (flat: ids, titles, durations and
/// uploaders only, no stream addresses yet — resolving those is the
/// playback path's job, once the user picks one). Runs on its own thread;
/// the result comes back through the channel. Never opens a browser.
pub fn search(query: String) -> std::sync::mpsc::Receiver<Result<SearchOutcome, String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new().name("rustcord-tube-search".into()).spawn(move || {
        let _ = tx.send(run_search(&query));
    });
    rx
}

fn run_search(query: &str) -> Result<SearchOutcome, String> {
    let Some(exe) = yt_dlp() else {
        return Err(crate::i18n::tr("YouTube search needs yt-dlp, which isn't installed here.").to_string());
    };
    let term = format!("ytsearch12:{query}");
    let out = std::process::Command::new(&exe)
        .args([
            "--no-warnings", "--flat-playlist", "--no-playlist", "--socket-timeout", "15",
            "--print", "%(id)s", "--print", "%(title)s", "--print", "%(duration_string)s", "--print", "%(uploader)s",
            "--", &term,
        ])
        .output();
    let out = match out {
        Ok(o) if o.status.success() => o,
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr);
            let line = err.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
            let msg = if line.is_empty() {
                crate::i18n::tr("YouTube search failed.").to_string()
            } else {
                format!("yt-dlp: {}", line.chars().take(160).collect::<String>())
            };
            log::info!("tube search: yt-dlp refused {query:?} ({msg})");
            return Err(msg);
        }
        Err(e) => {
            log::info!("tube search: couldn't run yt-dlp ({e})");
            return Err(crate::i18n::tr("YouTube search needs yt-dlp, which couldn't be started.").to_string());
        }
    };
    // Four prints per hit, in order. Anything malformed is skipped, never
    // trusted (ids are checked the way the embed path checks them).
    let text = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = text.lines().collect();
    let mut hits = Vec::new();
    for quad in lines.chunks(4) {
        let [id, title, dur, up] = quad else { break };
        let id = id.trim();
        let ok = (6..=20).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !ok {
            continue;
        }
        let na = |s: &str| -> String {
            let s = s.trim();
            if s == "NA" || s.is_empty() { String::new() } else { s.to_string() }
        };
        hits.push(SearchHit {
            id: id.to_string(),
            title: na(title),
            duration: na(dur),
            uploader: na(up),
        });
    }
    Ok(SearchOutcome { query: query.to_string(), hits })
}

/// Ask yt-dlp for the stream addresses of `watch`. Runs on its own thread
/// (extraction takes a second or two); failures come back as data, never
/// panics, and the caller decides what to tell the user.
fn resolve(watch: &str) -> TubeOutcome {
    let Some(exe) = yt_dlp() else { return TubeOutcome::Webview };
    // A muxed mp4 first (one address does picture and sound, the cheap
    // path), then a demuxed pair capped at 720p — past that the player
    // scales down anyway, and bigger streams only cost network and RAM.
    // H.264 is preferred within the pair: it decodes everywhere, while
    // AV1 (the other 720p mp4s) needs a decoder some installs lack.
    let format = "best[height<=720][ext=mp4]/bestvideo[height<=720][ext=mp4][vcodec^=avc]+bestaudio[ext=m4a]/bestvideo[height<=720][ext=mp4]+bestaudio[ext=m4a]/bestvideo[height<=720]+bestaudio/best";
    let out = std::process::Command::new(&exe)
        .args(["--no-playlist", "--no-warnings", "--socket-timeout", "15", "-g", "-f", format, "--", watch])
        .output();
    let out = match out {
        Ok(o) if o.status.success() => o,
        Ok(o) => {
            // yt-dlp said no (removed video, age gate, …): its first stderr
            // line says why, trimmed and short; the webview player is the
            // honest fallback either way.
            let err = String::from_utf8_lossy(&o.stderr);
            let line = err.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
            let msg = (!line.is_empty()).then(|| format!("yt-dlp: {}", line.chars().take(160).collect::<String>()));
            log::info!("tube player: yt-dlp refused {watch} ({:?})", msg.as_deref());
            return TubeOutcome::Failed(msg);
        }
        Err(e) => {
            log::info!("tube player: couldn't run yt-dlp ({e})");
            return TubeOutcome::Webview;
        }
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let urls: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    match urls.as_slice() {
        [one] => TubeOutcome::Native((*one).to_string()),
        [video, audio, ..] => TubeOutcome::NativePair { video: (*video).to_string(), audio: (*audio).to_string() },
        _ => TubeOutcome::Failed(Some(crate::i18n::tr("yt-dlp found no streams for this video.").to_string())),
    }
}

/// The search window's state, drawn by `RustCord::manage_tube` (which owns
/// it alongside the embed player): a query box, the results of the last
/// completed search, and whatever a just-clicked result asked for.
pub struct TubeSearch {
    /// What's in the box (Enter searches).
    pub query: String,
    /// The search currently running, if any (its channel is polled each
    /// frame; the thread exits after this one search).
    pending: Option<std::sync::mpsc::Receiver<Result<SearchOutcome, String>>>,
    /// The query that search was for (shown while it runs).
    pending_for: String,
    /// The last completed search and its hits.
    done: Option<SearchOutcome>,
    /// A failed search's message.
    error: Option<String>,
    /// A result the user clicked: its watch page and title, to play.
    chosen: Option<(String, String)>,
    /// Results scrolled to the bottom once, so every thumbnail starts
    /// loading through the image cache right away.
    warmed: bool,
}

impl TubeSearch {
    pub fn new() -> Self {
        Self { query: String::new(), pending: None, pending_for: String::new(), done: None, error: None, chosen: None, warmed: false }
    }

    /// Is a search still running?
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// The result the user just picked, if any (watch page, title). Picking
    /// starts playback the same way an embed click does.
    pub fn take_chosen(&mut self) -> Option<(String, String)> {
        self.chosen.take()
    }

    /// Start searching for `q` (nothing while one is already running).
    fn start_search(&mut self, q: String) {
        if self.pending.is_some() || q.trim().is_empty() {
            return;
        }
        self.pending_for = q.clone();
        self.pending = Some(search(q));
        self.error = None;
        self.warmed = false;
    }

    /// Poll the running search (called every frame while the window is up).
    fn poll(&mut self) {
        let Some(rx) = self.pending.as_ref() else { return };
        match rx.try_recv() {
            Ok(Ok(out)) => {
                self.done = Some(out);
                self.error = None;
                self.pending = None;
            }
            Ok(Err(e)) => {
                self.error = Some(e);
                self.pending = None;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
            }
        }
    }

    /// Draw the search box and its results into `ui` (the box is at the
    /// top; results scroll below it). Clicking a result asks for playback
    /// (see `take_chosen`).
    fn draw(&mut self, ui: &mut egui::Ui) {
        self.poll();
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let out = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .id(egui::Id::new("tube-search-input"))
                    .hint_text(crate::i18n::tr("Search YouTube"))
                    .desired_width(ui.available_width() - 92.0),
            );
            let btn_clicked = ui.add(egui::Button::new(crate::i18n::tr("Search"))).on_hover_cursor(CursorIcon::PointingHand).clicked();
            if btn_clicked || (out.lost_focus() && ctx.input(|i| i.key_pressed(egui::Key::Enter))) {
                let q = self.query.trim().to_string();
                self.start_search(q);
            }
            if out.hovered() {
                ctx.request_repaint();
            }
        });
        if self.busy() {
            ctx.request_repaint();
        }

        egui::ScrollArea::vertical().id_salt("tube-search-results").auto_shrink([false, false]).show(ui, |ui| {
            if self.busy() {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(16.0));
                    ui.label(egui::RichText::new(format!("{}…", self.pending_for)).color(crate::style::rgba(255, 255, 255, 200)));
                });
                return;
            }
            if let Some(e) = &self.error {
                ui.label(egui::RichText::new(e.clone()).color(crate::style::rgba(255, 120, 120, 255)));
                return;
            }
            let Some(out) = &self.done else { return };
            if out.hits.is_empty() {
                ui.label(egui::RichText::new(crate::i18n::tr("No results")).color(crate::style::rgba(255, 255, 255, 170)));
                return;
            }
            // Warm every thumbnail through the image cache at once, so the
            // list fills in instead of one picture per frame.
            if !self.warmed {
                for h in &out.hits {
                    let _ = egui::Image::new(h.thumb()).load_for_size(&ctx, egui::vec2(168.0, 94.0));
                }
                self.warmed = true;
            }
            for h in out.hits.clone() {
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 94.0), Sense::click());
                let hovered = resp.hovered();
                let clicked = resp.clicked();
                resp.clone().on_hover_cursor(CursorIcon::PointingHand);
                let painter = ui.painter_at(rect);
                if hovered {
                    painter.rect_filled(rect, 6.0, crate::style::rgba(255, 255, 255, 18));
                }
                let thumb = egui::Rect::from_min_size(rect.min + egui::vec2(6.0, 6.0), egui::vec2(144.0, 82.0));
                painter.rect_filled(thumb, 4.0, crate::style::rgba(255, 255, 255, 24));
                crate::ui::paint_cover(ui, thumb, &h.thumb(), egui::Rounding::same(4.0));
                if !h.duration.is_empty() {
                    let g = painter.layout_no_wrap(h.duration.clone(), crate::style::medium(11.0), Color32::WHITE);
                    let b = egui::Rect::from_min_size(thumb.max - g.size() - egui::vec2(8.0, 4.0), g.size() + egui::vec2(8.0, 4.0));
                    painter.rect_filled(b, 3.0, Color32::from_black_alpha(170));
                    painter.galley(b.min + egui::vec2(4.0, 2.0), g, Color32::WHITE);
                }
                let area = egui::Rect::from_min_max(thumb.max + egui::vec2(8.0, 2.0), rect.max - egui::vec2(8.0, 4.0));
                let painter = painter.clone();
                let mut y = area.top();
                let mut put = |text: &str, font: egui::FontId, color: Color32| {
                    if y > area.bottom() - 14.0 {
                        return;
                    }
                    let job = egui::epaint::text::LayoutJob::single_section(text.to_string(), font.into());
                    let g = painter.layout_job(job, color, area.width());
                    painter.galley(egui::pos2(area.left(), y), g.clone(), color);
                    y += g.size().y + 2.0;
                };
                put(&h.title, crate::style::medium(14.0), Color32::WHITE);
                if !h.uploader.is_empty() {
                    put(&h.uploader, crate::style::medium(12.0), crate::style::rgba(255, 255, 255, 170));
                }
                if clicked {
                    self.chosen = Some((h.watch(), h.title.clone()));
                }
            }
        });
    }

    /// Draw the window (called every frame while it is open, like the
    /// player's). A separate viewport from the player's, so searching and
    /// playing stay two windows that can be open at once.
    pub fn show(&mut self, ctx: &egui::Context) {
        let mut builder = egui::ViewportBuilder::default()
            .with_title(format!("{} — YouTube", crate::i18n::tr("Search")))
            .with_resizable(true)
            .with_inner_size([620.0, 560.0])
            .with_min_inner_size([420.0, 360.0]);
        ctx.show_viewport_immediate(self.viewport_id(), builder, |ctx, class| {
            if class == egui::ViewportClass::Embedded {
                egui::Window::new(crate::i18n::tr("Search")).default_width(560.0).show(ctx, |ui| {
                    ui.set_min_height(420.0);
                    self.draw(ui);
                });
                return;
            }
            egui::CentralPanel::default().show(ctx, |ui| self.draw(ui));
        });
        let _ = &mut builder;
    }

    pub fn viewport_id(&self) -> egui::ViewportId {
        egui::ViewportId::from_hash_of("rustcord-tube-search-window")
    }
}

pub struct TubePlayer {
    pub key: crate::embed_view::Key,
    pub channel: discord::model::Id,
    /// The video's watch page (where "open" goes when there is no embed
    /// address of its own).
    pub watch: String,
    /// The embed's own address, when it had one.
    pub embed: Option<String>,
    title: Option<String>,
    player: crate::video_player::VideoPlayer,
    /// The window asked to close (its ✕), or was closed from the chat side.
    closing: bool,
    /// The user has resized the window: stop re-telling it the initial size.
    sized: bool,
    /// Set by the window's "open in browser" button (then it closes).
    open_url: Option<String>,
}

impl TubePlayer {
    /// Start a window player for a resolved pair (`audio: None` is one
    /// muxed stream address).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        ctx: &egui::Context,
        key: crate::embed_view::Key,
        channel: discord::model::Id,
        watch: String,
        embed: Option<String>,
        title: Option<String>,
        video: String,
        audio: Option<String>,
    ) -> Self {
        Self {
            key,
            channel,
            watch,
            embed,
            title,
            player: crate::video_player::VideoPlayer::start_pair(ctx, video, audio, false),
            closing: false,
            sized: false,
            open_url: None,
        }
    }

    /// Did the user close the window (or was it closed from the chat side)?
    pub fn closing(&self) -> bool {
        self.closing
    }

    /// Close it (from the chat side: the embed was stopped, the channel
    /// changed, another player took over).
    pub fn close(&mut self) {
        self.closing = true;
    }

    /// The "open in browser" address the window asked for, if any.
    pub fn take_open_url(&mut self) -> Option<String> {
        self.open_url.take()
    }

    /// The playing state, for the embed pill (toggle/stop from the chat).
    pub fn state(&self) -> crate::video_player::VideoState {
        self.player.state()
    }

    /// Play / pause (a finished video starts over), like the inline player.
    pub fn toggle(&mut self) {
        self.player.toggle();
    }

    pub fn viewport_id(&self) -> egui::ViewportId {
        egui::ViewportId::from_hash_of("rustcord-tube-window")
    }

    /// Where "open in browser" goes: the embed's own address, else the
    /// watch page.
    fn open_target(&self) -> String {
        self.embed.clone().unwrap_or_else(|| self.watch.clone())
    }

    /// Draw the window's picture and controls into `ui` (the window is
    /// `rect` big; the bottom 36 px are the controls bar).
    fn draw(&mut self, ui: &mut egui::Ui) {
        let rect = ui.available_rect_before_wrap();
        let bar_h = 36.0;
        let pic = Rect::from_min_max(rect.min, egui::pos2(rect.right(), rect.bottom() - bar_h));
        // The picture, shown when its time comes on the pipeline's clock.
        let st = self.player.state();
        match (&self.player.texture, &st.error) {
            (Some(tex), _) => {
                let ts = tex.size_vec2();
                let scale = (pic.width() / ts.x).min(pic.height() / ts.y);
                egui::Image::from_texture(tex).paint_at(ui, Rect::from_center_size(pic.center(), ts * scale));
            }
            (None, Some(err)) => {
                ui.painter().text(pic.center() - egui::vec2(0.0, 10.0), Align2::CENTER_CENTER, err.clone(), FontId::proportional(13.0), Color32::WHITE);
                ui.painter().text(pic.center() + egui::vec2(0.0, 12.0), Align2::CENTER_CENTER, crate::i18n::tr("Click to open it in your browser"), FontId::proportional(12.0), crate::style::rgba(255, 255, 255, 170));
            }
            (None, None) if st.loading => {
                egui::Spinner::new().size(32.0).color(Color32::WHITE).paint_at(ui, Rect::from_center_size(pic.center(), egui::vec2(32.0, 32.0)));
            }
            (None, None) if !st.playing => {
                ui.painter().circle_filled(pic.center(), 24.0, Color32::from_black_alpha(153));
                ui.painter().text(pic.center() + egui::vec2(1.0, 0.0), Align2::CENTER_CENTER, crate::style::icon::PLAY, crate::style::icon_font(24.0), Color32::WHITE);
            }
            _ => {}
        }
        // A click on the picture plays / pauses (or, when the native path
        // failed, opens the video in the browser and closes the window).
        let pic_resp = ui.interact(pic, ui.id().with("tube-pic"), Sense::click());
        if pic_resp.clicked() {
            if st.error.is_some() {
                self.open_url = Some(self.open_target());
                self.closing = true;
            } else {
                self.player.toggle();
            }
        }

        // The controls bar: play/pause, time, seek, mute, open.
        let bar = Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - bar_h), rect.max);
        let glyph = if st.playing { crate::style::icon::PAUSE } else { crate::style::icon::PLAY };
        let play_r = Rect::from_min_size(bar.min, egui::vec2(bar_h, bar_h));
        let play_b = ui.interact(play_r, ui.id().with("tube-play"), Sense::click());
        let play_tip = if st.playing { "Pause" } else { "Play" };
        let play_clicked = play_b.clicked();
        let play_hovered = play_b.hovered();
        play_b.clone().on_hover_cursor(CursorIcon::PointingHand).on_hover_text(crate::i18n::tr(play_tip));
        if play_clicked {
            self.player.toggle();
        }
        let open_r = Rect::from_min_size(egui::pos2(bar.right() - 72.0, bar.top()), egui::vec2(bar_h, bar_h));
        let open_b = ui.interact(open_r, ui.id().with("tube-open"), Sense::click());
        let open_clicked = open_b.clicked();
        let open_hovered = open_b.hovered();
        open_b.clone().on_hover_cursor(CursorIcon::PointingHand).on_hover_text(crate::i18n::tr("Open in Browser"));
        let mute_r = Rect::from_min_size(egui::pos2(bar.right() - 36.0, bar.top()), egui::vec2(bar_h, bar_h));
        let mute_b = ui.interact(mute_r, ui.id().with("tube-mute"), Sense::click());
        let mute_tip = if self.player.muted { "Unmute" } else { "Mute" };
        let mute_clicked = mute_b.clicked();
        let mute_hovered = mute_b.hovered();
        mute_b.clone().on_hover_cursor(CursorIcon::PointingHand).on_hover_text(crate::i18n::tr(mute_tip));
        let painter = ui.painter_at(bar);
        painter.rect_filled(bar, 0.0, crate::style::rgba(255, 255, 255, 14));
        let paint_btn = |r: Rect, glyph: &str, size: f32, hovered: bool| {
            painter.text(r.center(), Align2::CENTER_CENTER, glyph, crate::style::icon_font(size), Color32::WHITE.gamma_multiply(if hovered { 1.0 } else { 0.85 }));
        };
        paint_btn(play_r, glyph, 18.0, play_hovered);
        if open_clicked {
            self.open_url = Some(self.open_target());
            self.closing = true;
        }
        if mute_clicked {
            self.player.toggle_mute();
        }
        let total = st.duration.map(crate::video_player::fmt_time).unwrap_or_else(|| "-:--".into());
        let time = format!("{} / {}", crate::video_player::fmt_time(st.position), total);
        let g = painter.layout_no_wrap(time, crate::style::medium(12.0), Color32::WHITE);
        let at_x = bar.left() + 44.0;
        painter.galley(egui::pos2(at_x, bar.center().y - g.size().y / 2.0), g.clone(), Color32::WHITE);
        // Seek rail in what is left of the bar (7 px either side, like the
        // chat player's).
        let rail = Rect::from_min_max(egui::pos2(at_x + g.size().x + 15.0, bar.center().y - 3.0), egui::pos2(bar.right() - 104.0, bar.center().y + 3.0));
        if rail.width() > 24.0 {
            let frac = match st.duration {
                Some(d) if d > 0.0 => (st.position / d).clamp(0.0, 1.0) as f32,
                _ => 0.0,
            };
            let sr = ui.interact(rail.expand2(egui::vec2(0.0, 9.0)), ui.id().with("tube-seek"), Sense::click_and_drag());
            let at = |x: f32| ((x - rail.left()) / rail.width()).clamp(0.0, 1.0);
            let shown = match sr.interact_pointer_pos().filter(|_| sr.dragged()) {
                Some(p) => at(p.x),
                None => frac,
            };
            painter.rect_filled(rail, 3.0, crate::style::rgba(201, 202, 206, 77));
            let filled = Rect::from_min_max(rail.min, egui::pos2(rail.left() + rail.width() * shown, rail.max.y));
            painter.rect_filled(filled, 3.0, Color32::from_rgb(0x58, 0x65, 0xf2));
            if sr.hovered() || sr.dragged() {
                painter.circle_filled(egui::pos2(filled.right(), rail.center().y), 6.0, Color32::WHITE);
            }
            if sr.clicked() || sr.drag_stopped() {
                if let Some(p) = sr.interact_pointer_pos().or_else(|| ui.input(|i| i.pointer.latest_pos())) {
                    self.player.seek(at(p.x));
                }
            }
            sr.on_hover_cursor(CursorIcon::PointingHand);
        }
        paint_btn(open_r, "\u{E8A7}", 15.0, open_hovered);
        let mg = if self.player.muted { crate::style::icon::MUTE } else { crate::style::icon::SPEAK };
        paint_btn(mute_r, mg, 17.0, mute_hovered);
    }

    /// Draw the window (called every frame while it is open). The cleared
    /// player is dropped by the caller once `closing()` is true.
    pub fn show(&mut self, ctx: &egui::Context, audio: &mut crate::audio::AudioPlayer) {
        if self.closing {
            return;
        }
        self.player.pump(ctx, audio);
        // Keep repainting while a picture is moving, or an idle-repaint
        // app leaves it frozen mid-video. Paused, the next interaction
        // (or `pump`'s own repaint) is enough.
        let st = self.player.state();
        if st.playing || st.loading {
            ctx.request_repaint();
        }
        let title = self.title.clone().unwrap_or_else(|| "YouTube".to_string());
        let mut builder = egui::ViewportBuilder::default().with_title(format!("{title} — YouTube")).with_resizable(true);
        if !self.sized {
            builder = builder.with_inner_size([720.0, 452.0]).with_min_inner_size([320.0, 200.0]);
        }
        ctx.show_viewport_immediate(self.viewport_id(), builder, |ctx, class| {
            if class == egui::ViewportClass::Embedded {
                // This platform has no second window: a floating window in
                // the main one instead (stopped from the chat's pill).
                egui::Window::new(title.clone()).default_width(640.0).show(ctx, |ui| {
                    ui.set_min_height(360.0);
                    self.draw(ui);
                });
                return;
            }
            egui::CentralPanel::default().frame(egui::Frame::none().fill(Color32::BLACK)).show(ctx, |ui| self.draw(ui));
            let close_requested = ctx.input(|i| i.viewport().close_requested());
            if close_requested {
                // egui hides (not closes) a secondary window on ✕ unless it
                // is told: hide it and clear the event, then let
                // `manage_tube` drop the player.
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                self.closing = true;
            }
            if !self.sized {
                if let Some(inner) = ctx.input(|i| i.viewport().inner_rect) {
                    // The OS window is not the size we asked for: the user
                    // resized it, so stop asking for the initial size.
                    if (inner.width() - 720.0).abs() > 1.0 || (inner.height() - 452.0).abs() > 1.0 {
                        self.sized = true;
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn youtube_watch_pages() {
        let want = Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string());
        assert_eq!(youtube_watch(Some("YouTube"), "https://www.youtube.com/embed/dQw4w9WgXcQ", None), want);
        assert_eq!(youtube_watch(None, "https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ?rel=0", None), want);
        assert_eq!(youtube_watch(None, "https://www.youtube.com/shorts/dQw4w9WgXcQ", None), want);
        assert_eq!(youtube_watch(None, "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=42s", None), want);
        // The linked page, when the video address isn't one.
        assert_eq!(youtube_watch(Some("YouTube"), "https://example.com/player", Some("https://youtu.be/dQw4w9WgXcQ")), want);
        // Not YouTube, not an id, not https.
        assert_eq!(youtube_watch(Some("Vimeo"), "https://player.vimeo.com/video/76979871", None), None);
        assert_eq!(youtube_watch(None, "https://www.youtube.com/embed/x", None), None);
        assert_eq!(youtube_watch(None, "http://www.youtube.com/embed/dQw4w9WgXcQ", None), None);
        assert_eq!(youtube_watch(None, "https://www.youtube.com.evil.com/embed/dQw4w9WgXcQ", None), None);
    }
}
