//! Automatic updates, for a RustCord installed with RustCordSetup on Windows.
//!
//! A minute after it starts, and every six hours after that, RustCord asks
//! GitHub for its latest release. A newer version's installer is downloaded,
//! checked against the SHA-256 and the signature published beside it (made
//! with RustCord's update key, which isn't on GitHub, see [`UPDATE_KEY`]),
//! and run silently: the new
//! version is in place for the next start (the running program is moved
//! aside, as `rustcord.old`), and the title bar shows Discord's green
//! "Update Ready!" button, which restarts into it.
//!
//! Whether it does this is one registry value, `HKCU\Software\RustCord\
//! AutoUpdate` (0 = off, missing = on), set on the installer's last page and
//! in Settings → About. "Check for Updates" there works either way. Copies
//! that weren't installed (development builds, the Linux and macOS builds)
//! never check.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The latest published (not draft, not pre-release) release.
const LATEST: &str = "https://api.github.com/repos/VRonGitHub/RustCord/releases/latest";
/// The public page that redirects to the latest release's tag: read when the
/// API's allowance (60 an hour per address without a login) is used up (#275).
const LATEST_PAGE: &str = "https://github.com/VRonGitHub/RustCord/releases/latest";
/// Where installers are downloaded from (nothing else is run).
const DOWNLOADS: &str = "https://github.com/VRonGitHub/RustCord/releases/download/";
pub const RELEASES_PAGE: &str = "https://github.com/VRonGitHub/RustCord/releases";
/// The public half of RustCord's update key. An installer runs only with a
/// `.sig` made with its secret half (`rustcord-sign` in apps/setup, run by
/// build-installer.cmd on the maintainer's PC): publishing a release on
/// GitHub, the account's or a stolen login's, isn't enough to put code on
/// every installed RustCord.
const UPDATE_KEY: [u8; 32] = [
    0xcf, 0x95, 0x49, 0x8b, 0x3f, 0xfe, 0xd4, 0xcd, 0x28, 0xdc, 0x07, 0x77, 0x41, 0x33, 0x30, 0x14,
    0x65, 0x5a, 0xf6, 0x0b, 0xa2, 0x92, 0x9f, 0x45, 0x5a, 0x8c, 0x26, 0x12, 0x45, 0xe9, 0xf0, 0x5a,
];
const FIRST_CHECK: Duration = Duration::from_secs(60);
const EVERY: Duration = Duration::from_secs(6 * 3600);
const EXE: &str = "rustcord.exe";
const UNINSTALLER: &str = "rustcord-uninstall.exe";

#[derive(Clone, PartialEq)]
pub enum Status {
    /// Not checked yet.
    Idle,
    Checking,
    /// Nothing newer, as of then.
    UpToDate(chrono::DateTime<chrono::Local>),
    Downloading { version: String, done: u64, total: u64 },
    Installing(String),
    /// Installed: RustCord starts as this version from now on.
    Ready(String),
    Failed(String),
}

impl Status {
    /// Checking, downloading or installing.
    pub fn busy(&self) -> bool {
        matches!(self, Self::Checking | Self::Downloading { .. } | Self::Installing(_))
    }
}

pub struct Updater {
    status: Arc<Mutex<Status>>,
    enabled: bool,
    check_now: Sender<()>,
    dir: PathBuf,
}

impl Updater {
    /// Start checking in the background, if this copy was installed (the
    /// uninstaller sits beside it). None otherwise.
    pub fn start(ctx: &eframe::egui::Context) -> Option<Self> {
        if !cfg!(windows) {
            return None;
        }
        // Dev aid (`RUSTCORD_DEV_UPDATE_FROM=<version>`): a development build
        // acts as the installed copy at that version, checking right away,
        // so an update can be tried from start to end (it goes to the real
        // install, in %LOCALAPPDATA%\Programs\RustCord).
        let pretend = crate::diagnostics::dev_var("RUSTCORD_DEV_UPDATE_FROM").ok();
        let dir = if pretend.is_some() {
            PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Programs").join("RustCord")
        } else {
            let exe = std::env::current_exe().ok()?;
            if !exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case(EXE)) {
                return None;
            }
            exe.parent()?.to_path_buf()
        };
        if !dir.join(UNINSTALLER).exists() {
            return None;
        }
        let first = if pretend.is_some() { Duration::from_secs(5) } else { FIRST_CHECK };
        let version = pretend.unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
        let status = Arc::new(Mutex::new(Status::Idle));
        let (check_now, wake) = std::sync::mpsc::channel();
        let (shared, ctx, folder) = (status.clone(), ctx.clone(), dir.clone());
        std::thread::Builder::new().name("updater".into()).spawn(move || run(&shared, &wake, &ctx, &folder, version, first)).ok()?;
        Some(Self { status, enabled: enabled(), check_now, dir })
    }

    pub fn status(&self) -> Status {
        self.status.lock().map(|s| s.clone()).unwrap_or(Status::Idle)
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Turn automatic updates on or off (turning them on checks right away).
    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
        set_enabled(on);
        log::info!("updater: automatic updates turned {}", if on { "on" } else { "off" });
        if on && !self.status().busy() {
            let _ = self.check_now.send(());
        }
    }

    /// "Check for Updates": also installs what it finds, when updates are off.
    pub fn check_now(&self) {
        if !self.status().busy() {
            let _ = self.check_now.send(());
        }
    }

    /// The title bar's button: Some(true) when an update is ready, Some(false)
    /// while one is being fetched.
    pub fn title_bar_button(&self) -> Option<bool> {
        match self.status() {
            Status::Ready(_) => Some(true),
            Status::Downloading { .. } | Status::Installing(_) => Some(false),
            _ => None,
        }
    }

    /// The installed program (the new version, once one is ready).
    pub fn exe(&self) -> PathBuf {
        self.dir.join(EXE)
    }
}

/// The background thread: `installed` is the running version, and the first
/// check comes after `first`.
fn run(status: &Mutex<Status>, wake: &Receiver<()>, ctx: &eframe::egui::Context, dir: &Path, mut installed: String, first: Duration) {
    let set = |s: Status| {
        if let Ok(mut current) = status.lock() {
            *current = s;
        }
        ctx.request_repaint();
    };
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
    let Ok(client) = reqwest::Client::builder().timeout(Duration::from_secs(60)).user_agent("RustCord").build() else { return };
    // The program the last update moved aside (it was running then).
    let _ = std::fs::remove_file(dir.join("rustcord.old"));
    let mut next = Instant::now() + first;
    loop {
        let asked = match wake.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Ok(()) => true,
            Err(RecvTimeoutError::Timeout) => false,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if !asked {
            next = Instant::now() + EVERY;
            if !enabled() {
                continue;
            }
        }
        let ready = status.lock().ok().and_then(|s| if let Status::Ready(v) = &*s { Some(v.clone()) } else { None });
        set(Status::Checking);
        match runtime.block_on(update(&client, dir, &installed, &set)) {
            Ok(Some(version)) => {
                log::info!("updater: RustCord {version} is installed and starts next time");
                installed = version.clone();
                set(Status::Ready(version));
            }
            // (An update that is ready stays ready.)
            Ok(None) => set(ready.map_or_else(|| Status::UpToDate(chrono::Local::now()), Status::Ready)),
            Err(e) => {
                log::warn!("updater: {e}");
                set(ready.map_or(Status::Failed(e), Status::Ready));
            }
        }
    }
}

/// The release a `/releases/tag/<tag>` page is for, with its installer and
/// checksum where releases keep them (the installer is still checked
/// against that checksum).
fn release_at(page: &str) -> Option<serde_json::Value> {
    let tag = page.strip_prefix(RELEASES_PAGE)?.strip_prefix("/tag/")?.split(['?', '#']).next().filter(|t| !t.is_empty() && !t.contains('/'))?;
    let setup = format!("RustCordSetup-{}.exe", tag.trim_start_matches('v'));
    let asset = |name: String| serde_json::json!({ "name": name, "browser_download_url": format!("{DOWNLOADS}{tag}/{name}"), "size": 0 });
    Some(serde_json::json!({ "tag_name": tag, "assets": [asset(format!("{setup}.sha256")), asset(format!("{setup}.sig")), asset(setup)] }))
}

/// What an installer's signature covers: its version and its SHA-256
/// (lowercase hex), so a signed installer can't be published again as
/// another version. `rustcord-sign` signs the same text.
fn update_message(version: &str, sha256: &str) -> String {
    format!("RustCordSetup {version} {sha256}")
}

/// Whether `signature` (a `.sig` file: 128 hex digits) is `key`'s signature
/// of `version`'s installer with this SHA-256.
fn signed_by(key: &[u8; 32], version: &str, sha256: &str, signature: &str) -> bool {
    use ed25519_dalek::{Signature, VerifyingKey};
    let signature = signature.trim();
    if signature.len() != 128 || !signature.is_ascii() {
        return false;
    }
    let mut bytes = [0u8; 64];
    for (i, byte) in bytes.iter_mut().enumerate() {
        let Ok(b) = u8::from_str_radix(&signature[i * 2..i * 2 + 2], 16) else { return false };
        *byte = b;
    }
    let Ok(key) = VerifyingKey::from_bytes(key) else { return false };
    key.verify_strict(update_message(version, sha256).as_bytes(), &Signature::from_bytes(&bytes)).is_ok()
}

/// Install the latest release if it is newer than `installed`: its version
/// when it was.
async fn update(client: &reqwest::Client, dir: &Path, installed: &str, set: &impl Fn(Status)) -> Result<Option<String>, String> {
    let offline = |e: reqwest::Error| crate::i18n::trf("Couldn't reach GitHub ({e})", &[("e", &e)]);
    let answer = client.get(LATEST).header("Accept", "application/vnd.github+json").send().await.map_err(offline)?;
    let release: serde_json::Value = if matches!(answer.status().as_u16(), 403 | 429) {
        log::info!("updater: GitHub's API allowance is used up, reading the release page instead");
        let page = client.get(LATEST_PAGE).send().await.and_then(|r| r.error_for_status()).map_err(offline)?;
        release_at(page.url().as_str()).ok_or_else(|| crate::i18n::tr("GitHub's answer had no version in it").to_string())?
    } else {
        answer.error_for_status().map_err(offline)?.json().await.map_err(offline)?
    };
    let version = release["tag_name"].as_str().map(|t| t.trim_start_matches('v').to_string()).ok_or_else(|| crate::i18n::tr("GitHub's answer had no version in it").to_string())?;
    if !newer(&version, installed) {
        return Ok(None);
    }
    let name = format!("RustCordSetup-{version}.exe");
    let asset = |file: &str| {
        release["assets"].as_array().into_iter().flatten().find(|a| a["name"] == file).and_then(|a| Some((a["browser_download_url"].as_str()?.to_string(), a["size"].as_u64().unwrap_or(0))))
    };
    let (Some((url, size)), Some((sum_url, _))) = (asset(&name), asset(&format!("{name}.sha256"))) else {
        return Err(crate::i18n::trf("RustCord {version} has no Windows installer yet", &[("version", &version)]));
    };
    let Some((sig_url, _)) = asset(&format!("{name}.sig")) else {
        return Err(crate::i18n::trf("RustCord {version}'s installer isn't signed", &[("version", &version)]));
    };
    if !url.starts_with(DOWNLOADS) || !sum_url.starts_with(DOWNLOADS) || !sig_url.starts_with(DOWNLOADS) {
        return Err(crate::i18n::trf("RustCord {version}'s installer isn't on RustCord's release page", &[("version", &version)]));
    }
    let failed = |e: reqwest::Error| crate::i18n::trf("Couldn't download RustCord {version} ({e})", &[("version", &version), ("e", &e)]);
    let sums = client.get(&sum_url).send().await.and_then(|r| r.error_for_status()).map_err(failed)?.text().await.map_err(failed)?;
    let expected = sums.split_whitespace().next().filter(|h| h.len() == 64).ok_or_else(|| crate::i18n::trf("RustCord {version}'s checksum file is unreadable", &[("version", &version)]))?.to_ascii_lowercase();
    let signature = client.get(&sig_url).send().await.and_then(|r| r.error_for_status()).map_err(failed)?.text().await.map_err(failed)?;
    // (Checked before downloading too: an unsigned release isn't downloaded at all.)
    if !signed_by(&UPDATE_KEY, &version, &expected, &signature) {
        log::warn!("updater: RustCord {version}'s installer isn't signed with RustCord's update key; not installed");
        return Err(crate::i18n::trf("RustCord {version}'s installer isn't signed", &[("version", &version)]));
    }

    log::info!("updater: downloading RustCord {version}");
    let file = std::env::temp_dir().join(&name);
    let mut response = client.get(&url).timeout(Duration::from_secs(30 * 60)).send().await.and_then(|r| r.error_for_status()).map_err(failed)?;
    let total = response.content_length().unwrap_or(size);
    let downloaded = async {
        use sha2::Digest;
        use std::io::Write;
        let mut out = std::fs::File::create(&file).map_err(|e| crate::i18n::trf("Couldn't save the download ({e})", &[("e", &e)]))?;
        let mut hash = sha2::Sha256::new();
        let mut done = 0u64;
        let mut shown = u64::MAX;
        while let Some(chunk) = response.chunk().await.map_err(failed)? {
            out.write_all(&chunk).map_err(|e| crate::i18n::trf("Couldn't save the download ({e})", &[("e", &e)]))?;
            hash.update(&chunk);
            done += chunk.len() as u64;
            // (The page shows whole percents: no repaint for less.)
            let percent = done * 100 / total.max(1);
            if percent != shown {
                shown = percent;
                set(Status::Downloading { version: version.clone(), done, total });
            }
        }
        out.flush().map_err(|e| crate::i18n::trf("Couldn't save the download ({e})", &[("e", &e)]))?;
        let got: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        // `expected` is what the signature covers.
        if got == expected && signed_by(&UPDATE_KEY, &version, &got, &signature) {
            Ok(())
        } else {
            Err(crate::i18n::trf("RustCord {version}'s download was damaged (its checksum doesn't match)", &[("version", &version)]))
        }
    }
    .await;
    if let Err(e) = downloaded {
        let _ = std::fs::remove_file(&file);
        return Err(e);
    }

    // The installer's silent mode: it keeps the shortcuts and the settings,
    // and moves the running program aside instead of closing it.
    set(Status::Installing(version.clone()));
    log::info!("updater: installing RustCord {version}");
    let mut setup = std::process::Command::new(&file);
    setup.arg("/S").arg("--dir").arg(dir);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        setup.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let result = setup.status();
    let _ = std::fs::remove_file(&file);
    match result {
        Ok(s) if s.success() => Ok(Some(version)),
        Ok(s) => Err(crate::i18n::trf("RustCord {version}'s installer failed (exit code {code})", &[("version", &version), ("code", &s.code().unwrap_or(-1))])),
        Err(e) => Err(crate::i18n::trf("Couldn't start RustCord {version}'s installer ({e})", &[("version", &version), ("e", &e)])),
    }
}

/// Is version `a` newer than `b`? ("0.10.0" is newer than "0.9.2".)
fn newer(a: &str, b: &str) -> bool {
    let parts = |v: &str| v.split('.').map(|p| p.trim().parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    let (mut a, mut b) = (parts(a), parts(b));
    let len = a.len().max(b.len());
    a.resize(len, 0);
    b.resize(len, 0);
    a > b
}

#[cfg(windows)]
fn registry_names() -> (Vec<u16>, Vec<u16>) {
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    (wide("Software\\RustCord"), wide("AutoUpdate"))
}

/// Automatic updates are on (the installer's choice, or Settings').
#[cfg(windows)]
fn enabled() -> bool {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let (key, name) = registry_names();
    let mut value = 1u32;
    let mut size = 4u32;
    // SAFETY: NUL-terminated names; a DWORD and its size in bytes.
    let read = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&mut value as *mut u32).cast(), &mut size) };
    read != 0 || value != 0
}

#[cfg(windows)]
fn set_enabled(on: bool) {
    use windows_sys::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD};
    let (key, name) = registry_names();
    let value = u32::from(on);
    // SAFETY: NUL-terminated names; a DWORD and its size in bytes.
    let written = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_DWORD, (&value as *const u32).cast(), 4) };
    if written != 0 {
        log::warn!("updater: couldn't save the setting (error {written})");
    }
}

#[cfg(not(windows))]
fn enabled() -> bool {
    false
}

#[cfg(not(windows))]
fn set_enabled(_on: bool) {}

#[cfg(test)]
mod tests {

    #[test]
    fn the_release_page_names_the_latest_release() {
        let r = release_at("https://github.com/VRonGitHub/RustCord/releases/tag/v0.4.48").unwrap();
        assert_eq!(r["tag_name"], "v0.4.48");
        let urls: Vec<&str> = r["assets"].as_array().unwrap().iter().filter_map(|a| a["browser_download_url"].as_str()).collect();
        assert!(urls.contains(&"https://github.com/VRonGitHub/RustCord/releases/download/v0.4.48/RustCordSetup-0.4.48.exe"));
        assert!(urls.contains(&"https://github.com/VRonGitHub/RustCord/releases/download/v0.4.48/RustCordSetup-0.4.48.exe.sha256"));
        // (Not redirected: no tag, no release.)
        assert!(release_at("https://github.com/VRonGitHub/RustCord/releases/latest").is_none());
        assert!(release_at("https://example.com/releases/tag/v9").is_none());
    }
    use super::{newer, release_at, signed_by, update_message, UPDATE_KEY};

    #[test]
    fn the_signed_text_is_the_signers() {
        // The same text as rustcord-sign's test (apps/setup/src/bin/sign.rs).
        assert_eq!(update_message("0.4.48", "ab01"), "RustCordSetup 0.4.48 ab01");
    }

    #[test]
    fn only_the_update_keys_signature_of_that_version_passes() {
        use ed25519_dalek::Signer;
        let key = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
        let public = key.verifying_key().to_bytes();
        let sha = "3f".repeat(32);
        let hex = |s: ed25519_dalek::Signature| s.to_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>();
        let good = hex(key.sign(update_message("0.4.48", &sha).as_bytes()));
        assert!(signed_by(&public, "0.4.48", &sha, &good));
        assert!(signed_by(&public, "0.4.48", &sha, &format!("{good}\n")));
        // Another version, another installer, another key, or no signature.
        assert!(!signed_by(&public, "0.4.49", &sha, &good));
        assert!(!signed_by(&public, "0.4.48", &"40".repeat(32), &good));
        assert!(!signed_by(&UPDATE_KEY, "0.4.48", &sha, &good));
        assert!(!signed_by(&public, "0.4.48", &sha, ""));
        assert!(!signed_by(&public, "0.4.48", &sha, &"zz".repeat(64)));
        assert!(!signed_by(&public, "0.4.48", &sha, &"é".repeat(64)));
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(newer("0.4.39", "0.4.38"));
        assert!(newer("0.10.0", "0.9.2"));
        assert!(newer("1.0", "0.99.99"));
        assert!(!newer("0.4.38", "0.4.38"));
        assert!(!newer("0.4.38", "0.4.39"));
        assert!(!newer("0.4", "0.4.0"));
    }
}
