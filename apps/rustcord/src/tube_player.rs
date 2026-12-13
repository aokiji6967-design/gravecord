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
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, Duration};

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
#[derive(Clone)]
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
    // Already resolved (a hover prefetch, or an earlier play of this
    // embed): hand the streams over at once, no yt-dlp round-trip.
    let cached = cache_get(&req.watch);
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    {
        let mut g = slot().lock().unwrap_or_else(|e| e.into_inner());
        *g = Some(Job { rx, key: req.key, channel: req.channel, watch: req.watch.clone(), embed: req.embed.clone(), title: req.title.clone() });
    }
    if let Some(c) = cached {
        log::info!("tube player: streams already resolved for {}", req.watch);
        let _ = tx.send(c.into_outcome());
        return;
    }
    crate::video_player::warm_gst();
    // Share, never duplicate: if this video is already resolving (the
    // hover prefetch the click interrupted was mid-extraction), join
    // that one instead of racing a second yt-dlp against it — the race
    // is what made one logged resolve take 21 s while a finished one
    // sat unused.
    log::info!("tube player: resolving {}", req.watch);
    ensure_resolve(&req.watch, Some(tx));
}

/// Stop whatever is resolving (the window, if any, is closed by the
/// caller, which owns the player).
pub fn cancel() {
    if let Ok(mut g) = slot().lock() {
        *g = None;
    }
}

/// A resolved stream set kept for replays: YouTube's signed addresses
/// stay valid for a while, so a second play of the same embed (or a
/// hover-then-click) need not ask yt-dlp again.
#[derive(Clone)]
enum Cached {
    Native(String),
    Pair(String, String),
}

impl Cached {
    fn into_outcome(self) -> TubeOutcome {
        match self {
            Cached::Native(u) => TubeOutcome::Native(u),
            Cached::Pair(v, a) => TubeOutcome::NativePair { video: v, audio: a },
        }
    }
}

static CACHE: OnceLock<Mutex<HashMap<String, (Instant, Cached)>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<String, (Instant, Cached)>> {
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_get(watch: &str) -> Option<Cached> {
    let mut g = cache().lock().ok()?;
    g.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(3600));
    g.get(watch).map(|(_, c)| c.clone())
}

fn cache_put(watch: &str, out: &TubeOutcome) {
    let c = match out {
        TubeOutcome::Native(u) => Cached::Native(u.clone()),
        TubeOutcome::NativePair { video, audio } => Cached::Pair(video.clone(), audio.clone()),
        _ => return,
    };
    if let Ok(mut g) = cache().lock() {
        g.insert(watch.to_string(), (Instant::now(), c));
    }
}

/// Resolutions in flight, by watch page: every waiter for the same
/// video (a hover prefetch and the click that follows it, a replay
/// racing its own prefetch) hangs off the one yt-dlp run. The owner
/// publishes the outcome to all of them and drops the entry; the
/// result is in the cache before anyone is told, so a caller arriving
/// mid-publish takes the cache path instead of starting over.
static INFLIGHT: OnceLock<Mutex<HashMap<String, Vec<SyncSender<TubeOutcome>>>>> = OnceLock::new();

fn inflight() -> &'static Mutex<HashMap<String, Vec<SyncSender<TubeOutcome>>>> {
    INFLIGHT.get_or_init(|| Mutex::new(HashMap::new()))
}

fn publish(watch: &str, out: TubeOutcome) {
    let waiters = {
        let Ok(mut g) = inflight().lock() else { return };
        g.remove(watch).unwrap_or_default()
    };
    for tx in waiters {
        let _ = tx.send(out.clone());
    }
}

/// Make sure `watch` is being resolved, starting the one shared run
/// when nobody is on it yet. `tx` (when given) receives the outcome
/// like every other waiter.
fn ensure_resolve(watch: &str, tx: Option<SyncSender<TubeOutcome>>) {
    if let Some(c) = cache_get(watch) {
        if let Some(tx) = tx {
            let _ = tx.send(c.into_outcome());
        }
        return;
    }
    let owner = {
        let Ok(mut g) = inflight().lock() else {
            // Poisoned lock: resolve alone rather than strand the caller.
            let w = watch.to_string();
            if let Some(tx) = tx {
                let _ = std::thread::Builder::new().name("rustcord-tube".into()).spawn(move || {
                    let _ = tx.send(resolve(&w));
                });
            }
            return;
        };
        let owner = !g.contains_key(watch);
        let e = g.entry(watch.to_string()).or_default();
        if let Some(tx) = tx {
            e.push(tx);
        }
        owner
    };
    if owner {
        let w = watch.to_string();
        let _ = std::thread::Builder::new().name("rustcord-tube".into()).spawn(move || {
            let out = resolve(&w);
            publish(&w, out);
        });
    }
}

/// Which watch page a hover prefetch is resolving (one at a time).
static PREFETCHING: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn prefetching() -> &'static Mutex<Option<String>> {
    PREFETCHING.get_or_init(|| Mutex::new(None))
}

/// The pointer is resting on this embed's play button: resolve its
/// streams now, in the background, so the click that follows finds them
/// ready (yt-dlp's extraction is the slow step — seconds — and it can
/// overlap the hover). Also warms GStreamer, the other slow first step.
/// A resolution already running for a click is never disturbed, and a
/// hover never starts a second one for the same video.
pub fn prefetch(watch: &str) {
    crate::video_player::warm_gst();
    if cache_get(watch).is_some() || active() {
        return;
    }
    {
        let Ok(mut g) = prefetching().lock() else { return };
        if g.as_deref() == Some(watch) {
            return;
        }
        *g = Some(watch.to_string());
    }
    let watch = watch.to_string();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    ensure_resolve(&watch, Some(tx));
    let _ = std::thread::Builder::new().name("rustcord-tube-prefetch".into()).spawn(move || {
        if let Ok(out) = rx.recv() {
            if let Ok(mut g) = prefetching().lock() {
                if g.as_deref() == Some(watch.as_str()) {
                    *g = None;
                }
            }
            if matches!(out, TubeOutcome::Native(_) | TubeOutcome::NativePair { .. }) {
                log::info!("tube player: prefetched {watch}");
            }
        }
    });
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

/// Printed stream addresses → the outcome to play: one is a muxed
/// stream, two (or more) a demuxed picture+sound pair.
fn urls_outcome(urls: &[String]) -> TubeOutcome {
    match urls {
        [one] => TubeOutcome::Native(one.clone()),
        [video, audio, ..] => TubeOutcome::NativePair { video: video.clone(), audio: audio.clone() },
        _ => TubeOutcome::Failed(Some(crate::i18n::tr("yt-dlp found no streams for this video.").to_string())),
    }
}

/// Ask yt-dlp for the stream addresses of `watch`. Three passes race
/// (the `android_vr` client, the fast no-JS one, and the full one
/// behind it): timings vary a lot per video — some are 3 s no-JS vs
/// 6 s full, others 13 s vs 8 s — so the wall clock should be the
/// faster of the passes, not a fixed order (a slow pass that
/// hangs/fails also never wastes its whole run before another pass
/// starts). The
/// `android_vr` lane is the fastest on most videos (~2.5 s measured
/// vs 3.3-4.5 s no-JS) because it skips the JS-runtime page load the
/// full pass needs, while still signing its stream addresses through
/// yt-dlp itself — the raw signed addresses YouTube hands a bare
/// Innertube request are rejected (403) when fetched, so those can
/// never be raced in directly. The loser is killed the moment the
/// winner lands; addresses are identical in kind
/// (muxed, or a demuxed pair), only the pass differs. Runs on its
/// own thread; failures come back as data, never panics.
fn resolve(watch: &str) -> TubeOutcome {
    let t0 = Instant::now();
    let Some(exe) = yt_dlp() else { return TubeOutcome::Webview };
    // A muxed mp4 first (one address does picture and sound, the cheap
    // path), then a demuxed pair capped at 720p — past that the player
    // scales down anyway, and bigger streams only cost network and RAM.
    // H.264 is preferred within the pair: it decodes everywhere, while
    // AV1 (the other 720p mp4s) needs a decoder some installs lack.
    let format = "best[height<=720][ext=mp4]/bestvideo[height<=720][ext=mp4][vcodec^=avc]+bestaudio[ext=m4a]/bestvideo[height<=720][ext=mp4]+bestaudio[ext=m4a]/bestvideo[height<=720]+bestaudio/best";
    let (tx, rx) = std::sync::mpsc::sync_channel(3);
    let mut kids: Vec<std::process::Child> = Vec::new();
    let mut spawned = 0usize;
    // Each pass is tagged with the label logged when it wins: the
    // `android_vr` client lane first (fastest on most videos), then
    // the no-JS pass, then the full pass, which understands every
    // video the others refuse.
    let passes: [(&'static str, Option<&'static str>); 3] = [
        ("android-vr client", Some("android_vr")),
        ("no-js fast pass", None),
        ("full pass", None),
    ];
    for (label, client) in passes {
        let mut cmd = std::process::Command::new(&exe);
        cmd.args(["--no-playlist", "--no-warnings", "--socket-timeout", "15"]);
        if let Some(c) = client {
            cmd.args(["--extractor-args", &format!("youtube:player_client={c}")]);
        } else if label == "no-js fast pass" {
            cmd.arg("--no-js-runtimes");
        }
        cmd.args(["-g", "-f", format, "--", watch])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        match cmd.spawn() {
            Ok(mut child) => {
                spawned += 1;
                if let Some(mut so) = child.stdout.take() {
                    let mut se = child.stderr.take();
                    let tx2 = tx.clone();
                    let _ = std::thread::Builder::new().name("rustcord-tube-pass".into()).spawn(move || {
                        use std::io::Read;
                        let mut buf = Vec::new();
                        let _ = so.read_to_end(&mut buf);
                        let mut ebuf = Vec::new();
                        if let Some(mut e) = se.take() {
                            let _ = e.read_to_end(&mut ebuf);
                        }
                        let text = String::from_utf8_lossy(&buf);
                        let urls: Vec<String> = text.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
                        let etext = String::from_utf8_lossy(&ebuf);
                        let line = etext.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
                        let refusal = (!line.is_empty()).then(|| format!("yt-dlp: {}", line.chars().take(160).collect::<String>()));
                        let _ = tx2.send((label, urls, refusal));
                    });
                }
                kids.push(child);
            }
            Err(e) => {
                log::info!("tube player: couldn't run yt-dlp ({e})");
                return TubeOutcome::Webview;
            }
        }
    }
    drop(tx);
    let mut refusals: Vec<(&'static str, Option<String>)> = Vec::new();
    let mut done_passes = 0usize;
    // First non-empty answer wins; empty/refused passes are noted but
    // never block the others.
    let winner = loop {
        if done_passes >= spawned {
            break None;
        }
        match rx.recv() {
            Ok((label, urls, refusal)) => {
                done_passes += 1;
                if !urls.is_empty() {
                    break Some((label, urls));
                }
                refusals.push((label, refusal));
            }
            Err(_) => break None,
        }
    };
    for k in &mut kids {
        let _ = k.kill();
        let _ = k.wait();
    }
    match winner {
        Some((label, urls)) => {
            let out = urls_outcome(&urls);
            log::info!("tube player: resolved {watch} in {} ms ({label})", t0.elapsed().as_millis());
            cache_put(watch, &out);
            out
        }
        None => {
            // Every pass refused/empty: the full pass's refusal is the
            // honest one (the fast passes refuse some videos outright);
            // fall back to any refusal, then the generic message.
            let msg = refusals.iter().find(|(l, _)| *l == "full pass").and_then(|(_, m)| m.clone())
                .or_else(|| refusals.iter().find_map(|(_, m)| m.clone()))
                .unwrap_or_else(|| crate::i18n::tr("yt-dlp found no streams for this video.").to_string());
            log::info!("tube player: yt-dlp refused {watch} ({msg:?})");
            TubeOutcome::Failed(Some(msg))
        }
    }
}

/// The pop-out window's player: one native video player (a demuxed pair,
/// when YouTube served picture and sound apart), shown in its own window.
pub struct TubePlayer {
    pub key: crate::embed_view::Key,
    pub channel: discord::model::Id,
    /// The video's watch page (where "open" goes when there is no embed
    /// address of its own).
    pub watch: String,
    /// The embed's own address, when it had one.
    pub embed: Option<String>,
    title: Option<String>,
    /// `None` until the streams resolve: the window opens at once (with
    /// a spinner) and the player starts the moment they arrive.
    player: Option<crate::video_player::VideoPlayer>,
    muted: bool,
    /// The volume (0-1) the slider shows; kept in step with the player.
    volume: f32,
    /// While true the volume rail is expanded (hover/drag/keyboard).
    vol_open: bool,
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
            player: Some(crate::video_player::VideoPlayer::start_pair(ctx, video, audio, false)),
            muted: false,
            volume: 1.0,
            vol_open: false,
            closing: false,
            sized: false,
            open_url: None,
        }
    }

    /// A window before its streams resolve: shown at once with a
    /// spinner, so the click feels instant; `set_urls` starts the
    /// player when yt-dlp answers.
    pub fn pending(
        key: crate::embed_view::Key,
        channel: discord::model::Id,
        watch: String,
        embed: Option<String>,
        title: Option<String>,
    ) -> Self {
        Self {
            key,
            channel,
            watch,
            embed,
            title,
            player: None,
            muted: false,
            volume: 1.0,
            vol_open: false,
            closing: false,
            sized: false,
            open_url: None,
        }
    }

    /// Streams arrived: start (or restart) the player (`audio: None` is
    /// one muxed stream address).
    pub fn set_urls(&mut self, ctx: &egui::Context, video: String, audio: Option<String>) {
        let mut p = crate::video_player::VideoPlayer::start_pair(ctx, video, audio, self.muted);
        p.set_volume(self.volume);
        self.player = Some(p);
    }

    /// Set the volume (slider drag / wheel / keys): mute clears so the
    /// change is heard, like a media player's volume control.
    fn apply_volume(&mut self, v: f32) {
        self.volume = v.clamp(0.0, 1.0);
        if self.volume > 0.0 {
            self.muted = false;
        }
        if let Some(p) = &mut self.player {
            p.set_volume(self.volume);
            p.set_muted(self.muted);
        }
    }

    /// No player yet: still resolving.
    pub fn is_pending(&self) -> bool {
        self.player.is_none()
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
        match &self.player {
            Some(p) => p.state(),
            // Resolving: the window's spinner (and the embed's) show.
            None => crate::video_player::VideoState { playing: false, loading: true, position: 0.0, duration: None, error: None },
        }
    }

    /// Play / pause (a finished video starts over), like the inline player.
    pub fn toggle(&mut self) {
        if let Some(p) = &mut self.player {
            p.toggle();
        }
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
        let st = self.state();
        match (self.player.as_ref().and_then(|p| p.texture.as_ref()), &st.error) {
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
            } else if let Some(p) = &mut self.player {
                p.toggle();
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
            self.toggle();
        }
        let mute_r = Rect::from_min_size(egui::pos2(bar.right() - 36.0, bar.top()), egui::vec2(bar_h, bar_h));
        let open_r = Rect::from_min_size(egui::pos2(mute_r.left() - 151.0, bar.top()), egui::vec2(bar_h, bar_h));
        let open_b = ui.interact(open_r, ui.id().with("tube-open"), Sense::click());
        let open_clicked = open_b.clicked();
        let open_hovered = open_b.hovered();
        open_b.clone().on_hover_cursor(CursorIcon::PointingHand).on_hover_text(crate::i18n::tr("Open in Browser"));
        let mute_b = ui.interact(mute_r, ui.id().with("tube-mute"), Sense::click());
        let mute_tip_owned: String = if self.muted || self.volume <= 0.0 {
            crate::i18n::tr("Unmute").to_string()
        } else {
            format!("{}: {:.0}%", crate::i18n::tr("Volume"), self.volume * 100.0)
        };
        let mute_tip: &str = &mute_tip_owned;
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
        let vol_open_want = mute_hovered || self.vol_open;
        if self.vol_open {
            let vol_rail = Rect::from_min_max(egui::pos2(mute_r.left() - 100.0, bar.center().y - 3.0), egui::pos2(mute_r.left() - 15.0, bar.center().y + 3.0));
            let vr = ui.interact(vol_rail.expand2(egui::vec2(0.0, 9.0)), ui.id().with("tube-vol"), Sense::click_and_drag());
            let at = |x: f32| ((x - vol_rail.left()) / vol_rail.width()).clamp(0.0, 1.0);
            let shown = match vr.interact_pointer_pos().filter(|_| vr.dragged()) {
                Some(pos) => at(pos.x),
                None => self.volume,
            };
            if vr.drag_started() || vr.dragged() || vr.clicked() {
                if let Some(pos) = vr.interact_pointer_pos().or_else(|| ui.input(|i| i.pointer.latest_pos())) {
                    self.apply_volume(at(pos.x));
                }
            }
            if vr.hovered() || vr.dragged() {
                self.vol_open = true;
            }
            painter.rect_filled(vol_rail, 3.0, crate::style::rgba(201, 202, 206, 77));
            let filled = Rect::from_min_max(vol_rail.min, egui::pos2(vol_rail.left() + vol_rail.width() * shown.clamp(0.0, 1.0), vol_rail.max.y));
            painter.rect_filled(filled, 3.0, Color32::from_rgb(0x58, 0x65, 0xf2));
            if vr.hovered() || vr.dragged() {
                painter.circle_filled(egui::pos2(filled.right(), vol_rail.center().y), 6.0, Color32::WHITE);
            }
            vr.on_hover_cursor(CursorIcon::PointingHand);
        }
        if vol_open_want && !self.vol_open {
            self.vol_open = true;
        }
        if self.vol_open && !mute_hovered {
            let over_cluster = ui.ctx().input(|i| {
                i.pointer.hover_pos().is_some_and(|pos| {
                    let cluster = Rect::from_min_max(egui::pos2(mute_r.left() - 100.0, bar.top()), egui::pos2(mute_r.right(), bar.bottom()));
                    cluster.contains(pos)
                })
            });
            if !over_cluster && !ui.ctx().input(|i| i.pointer.any_down()) {
                self.vol_open = false;
            }
        }
        // Arrow keys while the pointer is on the volume cluster adjust it.
        {
            let (up, down) = ui.ctx().input(|i| (i.key_pressed(egui::Key::ArrowUp), i.key_pressed(egui::Key::ArrowDown)));
            if (up || down) && (mute_hovered || self.vol_open) {
                let d = if up { 0.05 } else { -0.05 };
                self.apply_volume(self.volume + d);
            }
        }
        if mute_clicked {
            self.muted = !self.muted;
            if self.muted {
                self.volume = 0.0;
            } else if self.volume <= 0.0 {
                self.volume = 1.0;
            }
            if let Some(p) = &mut self.player {
                p.set_volume(self.volume);
                p.set_muted(self.muted);
            }
            self.vol_open = true;
        }
        let total = st.duration.map(crate::video_player::fmt_time).unwrap_or_else(|| "-:--".into());
        let time = format!("{} / {}", crate::video_player::fmt_time(st.position), total);
        let g = painter.layout_no_wrap(time, crate::style::medium(12.0), Color32::WHITE);
        let at_x = bar.left() + 44.0;
        painter.galley(egui::pos2(at_x, bar.center().y - g.size().y / 2.0), g.clone(), Color32::WHITE);
        // Seek rail in what is left of the bar (7 px either side, like the
        // chat player's).
        let rail = Rect::from_min_max(egui::pos2(at_x + g.size().x + 15.0, bar.center().y - 3.0), egui::pos2(open_r.left() - 15.0, bar.center().y + 3.0));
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
                    if let Some(pl) = &mut self.player {
                        pl.seek(at(p.x));
                    }
                }
            }
            sr.on_hover_cursor(CursorIcon::PointingHand);
        }
        paint_btn(open_r, "\u{E8A7}", 15.0, open_hovered);
        let mg = if self.muted || self.volume <= 0.0 { crate::style::icon::MUTE } else { crate::style::icon::SPEAK };
        paint_btn(mute_r, mg, 17.0, mute_hovered);
    }

    /// Draw the window (called every frame while it is open). The cleared
    /// player is dropped by the caller once `closing()` is true.
    pub fn show(&mut self, ctx: &egui::Context, audio: &mut crate::audio::AudioPlayer) {
        if self.closing {
            return;
        }
        if let Some(p) = &mut self.player {
            p.pump(ctx, audio);
        }
        // Keep repainting while a picture is moving, or an idle-repaint
        // app leaves it frozen mid-video. Paused, the next interaction
        // (or `pump`'s own repaint) is enough.
        let st = self.state();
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
