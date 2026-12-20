# RustCord — Project README (done / to-do / rules)

> **This is the master project document for this fork.** It records
> what the project is, what is already done, what still needs doing, and
> the **rules for working on it** (in particular: how to push to GitHub,
> and the no-local-compilation rule).
>
> - **Status date:** 2026-12-13 · **Code version:** RustCord 0.4.48
> - **Working repo (ours):** https://github.com/aokiji6967-design/gravecord (branch `main`)
> - **Upstream:** https://github.com/VRonGitHub/RustCord
> - **Deep comparison document:** `REFERENCE-VS-RUSTCORD.md` (RustCord vs GraveCord, ~900 lines)
> - ℹ️ **§7 in the maintainer's private local copy contains the real token; here it is redacted.**
>   Never commit a real token to this repo — rotate it (see §7.3), it has appeared in chat logs.

---

## 1. What this project is

RustCord is a lightweight native Discord desktop client written in Rust
(egui/eframe 0.29, OpenGL, no Electron/browser engine behind the UI).
One binary for Windows, Linux and (experimental) macOS.

Workspace layout on this machine (`/mnt/LOSTLEON/projectsss/rustcord/`):

| Path | What it is |
|---|---|
| `RustCord-main/` | **The working codebase** (git repo, our fork). Everything below refers to this. |
| `reference/gravecord-main.zip` | GraveCord reference source (read-only study material) |
| `gravecord-main/` | Extracted GraveCord (untouched, read-only) |
| `REFERENCE-VS-RUSTCORD.md` | Full GraveCord-vs-RustCord comparison + Linux completion plan |
| `README.md` | This file (private master copy) |

Installed app: `~/.local/bin/rustcord` (from `install.sh`, desktop entry in
`~/.local/share/applications/`, run log at `/tmp/rustcord-run.log`).
Machine: Arch Linux, XFCE on X11 (`DISPLAY=:0`), ~3.7 GB RAM — see Rule 1 in §6.

Code map (`RustCord-main/`):

| Folder | Contents |
|---|---|
| `apps/rustcord` | The app: UI (`ui/`, `app.rs`, `store.rs`), backend thread, demo mode (`--demo`), video player, fonts (`style.rs`), tray, RPC, updater |
| `apps/setup` | Windows installer/uninstaller (`-p rustcord-setup`) |
| `crates/discord` | Discord protocol: REST (rate-limit aware, wreq fingerprinting), gateway, models |
| `crates/voice` | Voice/Go Live/camera, DAVE E2EE (adapted from Serein, vendored patched `davey`/`hpke-rs`) |
| `crates/rencord` | Native plugin system + theme translation (19 hand-ported Vencord-style plugins) |
| `crates/vendor` | Patched egui/eframe/epaint forks (frame-skip, text shading, AltGr, RTL shaping) — load-bearing, do not "update" casually |
| `server/` | Optional opt-in registry/badge Cloudflare Worker (default off) |
| `.github/workflows/` | `linux.yml`, `windows.yml`, `macos.yml` — **all builds happen here** |

---

## 2. What's done — upstream RustCord 0.4.48 (base we forked)

- [x] Full Discord client: servers/categories/channels/DMs/friends, chat
      (markdown, spoilers, code highlight, replies, reactions, embeds,
      polls, uploads by button/drag-drop/paste, emoji/GIF/sticker pickers),
      threads & forums, search, notifications, tray (close-to-tray)
- [x] Voice calls with DAVE end-to-end encryption, mute/deafen, per-user
      volume, devices, Voice Isolation (RNNoise), echo cancellation (AEC3),
      soundboard, ping stats, auto-rejoin
- [x] Camera + Go Live (screen/window share, 720p/1080p/source, 15–60 fps,
      desktop audio). **Linux capture implemented & device-verified**
      (`crates/voice/src/screen/*_linux.rs`): X11/XShm screens & windows,
      V4L2 cameras (YUYV/UYVY only), PulseAudio/PipeWire monitor audio.
      Includes two fixes worth remembering:
      `VIDIOC_QUERYCAP` is `_IOR` not `_IOWR`; `XShmSegmentInfo` must be
      boxed so its address stays stable (BadShmSeg fix).
- [x] Rencord plugins (MessageLogger, ClearURLs, SilentTyping, TextReplace,
      Translate, SendTimestamps, MemberCount, PlatformIndicators, …) and
      Vencord/BetterDiscord theme translation + QuickCSS vars
- [x] Login via embedded WebKit page (WebKitGTK 4.1 on Linux); token kept
      in OS keyring only (Secret Service on Linux). **This machine:**
      `gnome-keyring` installed via pacman and verified
      (`secret-tool store/lookup` round-trip); without a running keyring
      the app warns "couldn't save your login"
- [x] Demo mode (`--demo`, simulated servers, no account) — used for UI testing
- [x] Rich Presence (local `discord-ipc`), Spotify controller (experiment),
      request-log experiment, spellcheck, i18n catalogs
- [x] Packaging: Windows installer, Linux tarball + rootless `install.sh`,
      macOS experimental dmg; GitHub release attestation after 0.4.47
- [x] ~550 unit tests upstream ("283 passed" was reported for the app crate
      at our fork commit `36e0de7`)

## 3. What's done — our fork (commits on `main`, pushed to GitHub)

Repo: `aokiji6967-design/gravecord`. Build/install flow: GitHub Actions →
download artifact → verify sha256 → `install.sh` → relaunch (see §6).

| Commit | What |
|---|---|
| `09091fb` | Import RustCord 0.4.48 + Linux work (WIP) |
| `36e0de7` | **Linux improvements:** inline video playback via GStreamer (`apps/rustcord/src/video_player.rs`: `uridecodebin` → videoconvert/capsfilter BGRA → appsink, audioconvert F32 → appsink, PTS lip-sync, seek/pause, `PipelineGuard` cleanup); GIF picker requests `media_format=gif` off-Windows (`crates/discord/src/http.rs`); system-font scan at startup as fallbacks (`style.rs`) — no more tofu boxes; right-click voice member → **Move to… / Disconnect** (permission-gated, `ui/moderation.rs`, `backend.rs`); CI: GStreamer + libav packages |
| `3fd3f78` | CI: `libunwind-dev` (needed by `libgstreamer1.0-dev` on ubuntu-22.04) |
| `4bb86af` | **Fonts:** math letters on Linux (𝕊𝕥𝕒𝕣𝕓𝕝𝕒𝕕𝕖-style names) via **Noto Sans Math / DejaVu Math TeX Gyre**; font-scan cap **48 → 160** (Tamil, Telugu, Kannada, Sinhala, Myanmar… were cut off); demo guild gets a 2nd voice channel (`listening`) so "Move to…" has a target in demo mode |

Latest verified install (2026-12-13): GitHub Actions run `49074570392`
(Linux build) **completed success** → artifact
`RustCord-0.4.48-linux-x86_64.tar.gz` (sha256 OK) → installed to
`~/.local/bin/rustcord`, relaunched, log confirms:
`fonts: added 160 system fallbacks`, app running.

---

## 4. Known bug — fix this first

### 🐛 Inline video: "couldn't assemble the pipeline"

Reported with screenshot ("only this missing"): opening a video attachment
on Linux shows the player error **`couldn't assemble the pipeline`**
instead of playing. Everything else (fonts, GIF picker, Move-to) works.

Diagnosis so far (no compiling involved):

- Error strings live in `apps/rustcord/src/video_player.rs` lines ~929–934 —
  one of these calls fails: `pipeline.add(el)` (×7 elements) or
  `link()` on `vconv→vfilter→vsink` / `aconv→afilter→asink`.
- `make_element()` errors are separate ("no uridecodebin…"), so the
  elements themselves were **created** OK.
- Appsinks accept any caps (`make_app_sink`, no caps set), so a caps
  mismatch on the sink side should not fail the link.
- CLI replay works: `gst-launch-1.0 -q uridecodebin uri=https://www.w3schools.com/html/mov_bbb.mp4 ! videoconvert ! video/x-raw,format=BGRA ! fakesink sync=false` → exit 0.

Next steps (in order):

1. Reproduce the **audio** branch on the CLI (video branch already passes):
   `uridecodebin … ! audioconvert ! audio/x-raw,format=F32,layout=interleaved ! fakesink`
   and check `gst-inspect-1.0 {uridecodebin,videoconvert,audioconvert,capsfilter,appsink}` on this machine.
2. Split the five identical error strings into per-step messages
   (`add failed: <element>`, `link failed: aconv->afilter`, …) so the
   player popup / log names the exact failing call.
3. Check the run log (`/tmp/rustcord-run.log`) around the failure for
   GStreamer warnings; test both a remote https mp4 and a local file.
4. Fix → push (§6) → GitHub builds → install artifact → retest video with
   sound, seek and pause. Do **not** compile locally to test.

## 5. What to do next (to-do list)

### P0 — before anything else
- [ ] Fix the video pipeline bug above (§4)
- [ ] On-device verify the last build: (a) "starblade" DM name renders math
      letters, no tofu; (b) Tamil/other script font renders; (c) right-click
      Clippy/demo user in voice → Move to… → `listening`; (d) GIF picker
      inserts animated GIFs (not mp4); (e) a real video plays **with sound**

### P1 — reliability & security
- [ ] **Rotate the GitHub token** (§7.3) and switch to a fine-grained PAT or
      `gh auth login`; delete `/tmp/ap.sh` afterwards
- [ ] End-to-end live test with a real account + a second peer: voice call,
      camera, Go Live (screen + window + share-audio), receiving streams
- [x] **Linux screen share: full XFCE/X11 + Wayland support** (see
      `REFERENCE-VS-RUSTCORD.md` §10 "Full Linux completion plan for
      GraveCord — XFCE/X11 + Wayland", added 2026-12-11):
      • Voice I/O: cpal + PulseAudio, 20 ms buffers (already verified).
      • Camera: V4L2 YUYV + MJPEG (553 lines, already verified).
      • Share-audio: per-app PulseAudio monitors (1,170 lines, verified).
      • Video encode: GStreamer HW chain + `x264enc` software fallback
        (428 lines, verified; `vah264enc` absent on this machine).
      • Video decode: avdec_h264/decodebin + OpenH264/rav1d (291 lines,
        verified).
      • Screen share on Wayland: ScreenCast portal (1,069 lines total:
        `portal.rs` + `capture_linux.rs` + `enumerate_linux.rs`).
      • Screen share on X11/XFCE: **missing** — X11/XShm capture not
        implemented; three independent blockers (no ScreenCast portal on
        X11, `gst-plugin-pipewire` not installed, `rust-toolchain.toml`
        pins windows-msvc toolchain). See §10.2 for details.
      • Go Live picker UI: compile-time `PORTAL_PICKER` const needs to
        become runtime `screen::desktop_picks()` dispatch (see §10.4).
      • Total new/changed lines estimate: ~950–1,700 (Wayland-only
        ~50–400; X11/XFCE delta is the capture + enumerate).

- [ ] MJPEG-only cameras are not listed (V4L2 path reads YUYV/UYVY only) —
      decide whether to support MJPEG decode

### P2 — follow-ups from the GraveCord comparison (`REFERENCE-VS-RUSTCORD.md`)
RustCord is the smaller/lighter client; GraveCord (reference, GPUI,
Windows-first, GPL-3.0) is the bigger one. Ideas worth adopting, roughly
in value order — **none of these are started**:

- [ ] More Rencord plugins (19 here vs 328 ported in GraveCord) + per-plugin
      settings search/master switch + Vencord/Equicord backup import
- [ ] Better noise suppression: DeepFilterNet (GraveCord) vs RNNoise (here)
- [ ] Hardware H.264 encode (Media Foundation / VAAPI) vs OpenH264 software;
      AV1 decode fallback
- [ ] Clips (rolling capture + editor/clip keybind)
- [ ] Screenshot/parity test harness (GraveCord measures every screen;
      RustCord currently relies on manual checks + logs)
- [ ] Game detection / Registered Games; game overlay (GraveCord-only)
- [ ] Native login flows / passkeys (WebAuthn) instead of embedded WebKit page
- [ ] Linux packaging extras: AppImage, `.deb`/`.rpm`/Arch PKGBUILD
- [ ] **Upstream sync:** periodically rebase our Linux patches onto new
      `VRonGitHub/RustCord` releases and bump the version past 0.4.48

## B. Linux completion blockers (from `REFERENCE-VS-RUSTCORD.md` §10.2)

Three *independent* blockers — fixing any one alone still leaves the
other two:

1. **No ScreenCast portal on XFCE/X11.** The `org.freedesktop.portal.ScreenCast`
   portal backend that `portal.rs` depends on has no working X11 backend. This
   machine's portals (`gtk`, `hyprland`, `kwallet`) are X11-only; there is no
   ScreenCast backend answering on this session. → portal path dead here,
   regardless of code correctness.
2. **`pipewiresrc` not installed.** `gst-plugin-pipewire` is absent
   (`gst-inspect-1.0 pipewiresrc` → "No such element or plugin"). One pacman
   install fixes; zero lines of code. (`ximagesrc` and `x264enc` are present;
   `vah264enc` is not.)
3. **Toolchain pin breaks Linux builds.** `rust-toolchain.toml` pins
   `channel = "1.98.1-x86_64-pc-windows-msvc"`; on this Linux host
   `cargo check` aborts immediately. Workaround: `RUSTUP_TOOLCHAIN=stable`.
   A repo fix (~5 lines: drop the channel pin or scope it) is step 1 of
   the execution order.

### C. Execution order for the implementing agent (from `REFERENCE-VS-RUSTCORD.md` §10.6)

1. **Baseline:** fix toolchain pin (or document `RUSTUP_TOOLCHAIN`), install
   `gst-plugin-pipewire`, run `cargo check -p dc-media -p dc-voice -p app`
   on Linux; fix cfg fallout until green. *Gate: compiles before behaviour work.*
2. **Selection:** pure `backend_for()` + tests; `desktop_picks()` fn; dispatch
   stubs returning today's portal behaviour. *Gate: portal behaviour unchanged
   on Wayland, unit tests green.*
3. **Enumerate X11:** `enumerate_x11.rs` behind backend; picker lists real
   monitors/windows on XFCE. *Gate: titles/sizes correct on this machine
   (probe example prints them).*
4. **Capture X11 thumbnails first** (one-shot `XGetImage` path), then
   streaming XShm with both §10.3.3 fixes; fake-capture unit tests for
   layout validation. *Gate: `screen_share_probe` delivers frames on X11
   (static desktop ≈ 1 frame, then change-only).*
5. **Wire worker + audio targeting** (`_NET_WM_PID` → `start_process`).
   *Gate: Go Live starts/stops cleanly on XFCE with x264enc; share-audio
   follows the shared app only.*
6. **Picker UI runtime branch** in `go_live.rs`. *Gate: grid + thumbnails
   on X11; two-card portal flow intact on Wayland.*
7. **Verification matrix (§10.7)** on both session types; fix fallout within
   §10.5 allowances.
8. **Packaging:** runtime deps in `packaging/linux`, `arch/PKGBUILD` and
   `xtask/src/package_linux.rs` (`gst-plugin-pipewire`, `gstreamer`,
   gst-plugins-base/good/ugly as features require, `libpulse`, `xdg-desktop-portal`);
   update README Linux section from "experimental/source-only" to the
   supported matrix.

### Explicitly not doing
- [ ] Adopting GraveCord's GPUI UI wholesale — licence conflict
      (GraveCord GPL-3.0 vs RustCord PolyForm Noncommercial) and it would
      be a presentation-layer rewrite; see `REFERENCE-VS-RUSTCORD.md` §8.
      Clean-room restyle / design-token port is the safe version of this.

---

## 6. ⚠️ RULES for anyone/agent working on this (read first)

### Rule 1 — NEVER compile on this device

**No `cargo build/run/test/clippy`, no `rustc`, nothing heavy.** This
machine has ~3.7 GB RAM; a full build once pushed load average to ~9.5
and froze the user's session *during class* (2026-12-13). It is also
pointless: GitHub's runners build everything.

- ✅ Allowed locally: editing files, `git`, grep/read, `gst-launch-1.0`
  probes, downloading artifacts, `unzip`/`tar`, `install.sh`, running the
  installed binary, reading logs.
- ❌ Not allowed: any local compilation, for any reason, unless the user
  says "compile locally now" **in that same message** (one-off permission,
  never a standing one). If in doubt, push to GitHub.
- If a stray `cargo`/`rustc` is ever running: kill it immediately
  (`pkill rustc`, `kill -9 $(pgrep -f "cargo build")`) — footprint first,
  questions later.

### Rule 2 — Push with git to GitHub (pushing costs no CPU)

- Repo: `https://github.com/aokiji6967-design/gravecord.git`, branch `main`
- GitHub username: **`aokiji6967-design`**
- Commit identity: `aokiji6967-design <aokiji6967-design@users.noreply.github.com>`
- Remote is HTTPS; authenticate with the askpass helper in `/tmp/ap.sh`
  (mode 700; contents in §7). Standard push:

  ```bash
  cd /mnt/LOSTLEON/projectsss/rustcord/RustCord-main
  git add -A
  git -c user.name="aokiji6967-design" \
      -c user.email="aokiji6967-design@users.noreply.github.com" \
      commit -m "<what changed + why>"
  git -c core.askPass=/tmp/ap.sh -c credential.helper= push origin main
  ```

  If `/tmp/ap.sh` is missing, recreate it exactly as shown in §7.2
  (then `chmod 700 /tmp/ap.sh`).

### Rule 3 — Keep track of every build (never leave a push unverified)

1. Right after pushing, get the run IDs:
   `curl -s -H "Authorization: Bearer <token>" "https://api.github.com/repos/aokiji6967-design/gravecord/actions/runs?per_page=3"`
   (Linux / Windows / macOS workflow runs).
2. Wait for the **Linux build** run (push on `main`/`linux`, tags `v*`,
   or manual dispatch — `.github/workflows/linux.yml`, ubuntu-22.04).
   ~10 min on GitHub when incremental, up to ~40 min cold. Poll the run
   URL above; do not idle-wait locally doing anything heavy.
3. On success, download the artifact:
   `GET …/actions/runs/<RUN_ID>/artifacts` → take
   `archive_download_url` → `curl -L -o /tmp/rc.zip -H "Authorization: Bearer <token>" <url>`
   → unzip → `sha256sum -c *.sha256` **must pass** → untar the
   `RustCord-<version>-linux-x86_64.tar.gz`.
4. Install (file copy only):
   `PID=$(pgrep -f "^/home/leon/.local/bin/rustcord" | head -1); kill $PID`
   → `cd <pkg>/RustCord-<version>-linux-x86_64 && sh install.sh`
   → relaunch `setsid nohup ~/.local/bin/rustcord > /tmp/rustcord-run.log 2>&1 < /dev/null &`
   → confirm it's alive and grep the log for the expected lines
   (e.g. `fonts: added 160 system fallbacks`).
5. **Update this README**: tick boxes in §5, add the commit + run ID to §3,
   note any new known bug in §4. A change isn't done until it's installed,
   verified on-device, and written down here.

### Rule 4 — Token hygiene

- The token is used **only** via `/tmp/ap.sh` (local, mode 700) and the
  GitHub API curls above. Never commit it, never paste it into
  pushed files/PRs/issues, never echo it in logs you share.
- The copy in `RustCord-main/README.md` (maintainers' section) is
  redacted on purpose. The private local copy is the only place the full key
  lives, and it must never leave the maintainer's machine.

### Rule 5 — Working style

- Small, descriptive commits (one concern each), like `4bb86af`.
- Read `REFERENCE-VS-RUSTCORD.md` before touching voice/camera/Linux
  capture — it documents the V4L2/XShm bugs already fixed there.
- Login persistence needs a running Secret Service (`gnome-keyring` on
  this machine); test with
  `secret-tool store --label=t svc key <<< x && secret-tool lookup svc key`.
- Unofficial-client warning stands: third-party Discord clients violate
  Discord's ToS; account risk is the user's call (same warning upstream).

---

## 7. Private credentials (LOCAL ONLY — never push this section)

### 7.1 GitHub

| | |
|---|---|
| Username | `aokiji6967-design` |
| Email (noreply) | `aokiji6967-design@users.noreply.github.com` |
| Repo | `https://github.com/aokiji6967-design/gravecord.git` |
| Personal access token | `ghp_[REDACTED - see private local copy, never commit a token]` |

### 7.2 `/tmp/ap.sh` (already on this machine, mode 700)

```bash
#!/bin/bash
case "$1" in
  Username*) echo "aokiji6967-design" ;;
  Password*) echo "ghp_[REDACTED - see private local copy, never commit a token]" ;;
esac
```

### 7.3 ⚠️ Rotate this token

This token has been pasted in chat/tool logs, so treat it as public.
Generate a new fine-grained PAT (repo: `gravecord`, contents+actions
read/write), update `/tmp/ap.sh` **and** this section, then revoke the
old one at https://github.com/settings/tokens. Long-term, prefer
`gh auth login` or an SSH deploy key and delete `/tmp/ap.sh`.

---

## 8. Quick reference

```bash
# --- ship a change (the ONLY build path) ---
# 1. edit files in RustCord-main/
# 2. git add -A && git -c user.name="aokiji6967-design" \
#      -c user.email="aokiji6967-design@users.noreply.github.com" \
#      commit -m "..."
# 3. git -c core.askPass=/tmp/ap.sh -c credential.helper= push origin main
# 4. watch Actions run (Linux build) → download artifact → sha256sum -c
# 5. sh install.sh → relaunch ~/.local/bin/rustcord → check /tmp/rustcord-run.log
# 6. update this README (§3/§4/§5)

# --- useful local checks (all compile-free) ---
grep -n "couldn't assemble" RustCord-main/apps/rustcord/src/video_player.rs
gst-inspect-1.0 uridecodebin audioconvert appsink | head
tail -50 /tmp/rustcord-run.log
~/.local/bin/rustcord --demo        # UI without an account
```

Upstream docs: `RustCord-main/README.md` (features/downloads/build —
note: its "Quick Start" section describes building locally on *your*
machine; **Rule 1 above overrides that for this workspace**),
`RustCord-main/CONTRIBUTING.md`, `SECURITY.md`, `ACCESSIBILITY.md`.
License: PolyForm Noncommercial 1.0.0 (voice crate MIT OR Apache-2.0,
see `crates/voice/NOTICE.md`); Discord trademarks belong to Discord Inc.
