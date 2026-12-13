<div align="center">

<img src="apps/rustcord/assets/rustcord.svg" width="128" alt="RustCord logo">

# RustCord

**A lightweight, native Discord client for Windows, Linux and macOS, written in Rust.**<br>
No Electron, no browser engine: one small program that looks and feels like Discord.

<a href="#downloads">📦 Downloads</a> •
<a href="#highlights">⚡ Highlights</a> •
<a href="#showcase">✨ Showcase</a> •
<a href="#benchmarks">📊 Benchmarks</a> •
<a href="#quick-start">🛠️ Quick Start</a> •
<a href="#features">📋 Features</a> •
<a href="#rencord">🧩 Rencord</a> •
<a href="#architecture">🏗️ Architecture</a> •
<a href="#faq">❓ FAQ</a>

[![Release](https://img.shields.io/github/v/release/VRonGitHub/RustCord?label=release&color=5865F2)](https://github.com/VRonGitHub/RustCord/releases)
[![Downloads](https://img.shields.io/github/downloads/VRonGitHub/RustCord/total?color=3ba55c)](https://github.com/VRonGitHub/RustCord/releases)
[![Stars](https://img.shields.io/github/stars/VRonGitHub/RustCord?color=f0b232)](https://github.com/VRonGitHub/RustCord/stargazers)
![Rust](https://img.shields.io/badge/rust-1.98%2B-dea584?logo=rust)
![UI](https://img.shields.io/badge/ui-egui%20%2F%20OpenGL-e67e22)
![Platform](https://img.shields.io/badge/platform-Windows%20%7C%20Linux%20%7C%20macOS%20(experimental)-0078d6)
[![License](https://img.shields.io/badge/license-PolyForm%20Noncommercial-ed4245)](LICENSE)

<img src="docs/screenshots/chat.png" width="900" alt="RustCord showing a server's chat, channel list and member list">

</div>

> [!WARNING]
> RustCord is unofficial and not made or endorsed by Discord. Third-party clients are against
> Discord's Terms of Service and could get your account flagged. Use it at your own risk.

<a id="downloads"></a>
## 📦 Downloads

Everything is on the [Releases](https://github.com/VRonGitHub/RustCord/releases) page.
Only download RustCord from there. Releases after 0.4.47 can't be changed once published and
come with GitHub's release attestation, so with the [GitHub CLI](https://cli.github.com) you can
check that a file is exactly the one published here:
`gh release verify-asset v<version> <file> -R VRonGitHub/RustCord`.

**Windows:** run **`RustCordSetup-<version>.exe`**. Windows 10 (1903 or newer) or Windows 11; no
administrator rights needed.

- The installer isn't code-signed, so SmartScreen may warn the first time: **More info → Run anyway**.
- Check your download against its `.sha256` file with
  `(Get-FileHash -Algorithm SHA256 .\RustCordSetup-<version>.exe).Hash`.
- Updating is running a newer installer: your settings and login stay.

**Linux (experimental):** download **`RustCord-<version>-linux-x86_64.tar.gz`**, unpack it and run
`./install.sh` (for your account only, no root). It adds RustCord to your app menu;
`./install.sh --uninstall` removes it again.

- Needs a 64-bit distribution from 2022 or newer (Ubuntu 22.04+, Debian 12+, Fedora 36+, Arch…)
  with WebKitGTK 4.1 for the login page: `sudo apt install libwebkit2gtk-4.1-0` on Ubuntu/Debian,
  `sudo dnf install webkit2gtk4.1` on Fedora, `sudo pacman -S webkit2gtk-4.1` on Arch.
- Your login is kept in your desktop's keyring (GNOME Keyring or KDE Wallet). Some desktops,
  such as Lubuntu's, don't run one: `install.sh` says so, and without one RustCord asks you to
  log in at every start. `sudo apt install gnome-keyring libpam-gnome-keyring` and logging out
  and back in fixes that on Ubuntu/Debian.
- Chat, voice calls and everything else work. Go Live screen sharing and the camera work
  on Linux too: sharing picks monitors and windows through X11, cameras are read from the
  standard V4L2 nodes, and the share's audio is the desktop's mix from the default sound
  device's monitor (PulseAudio or PipeWire's pipewire-pulse). On a Wayland desktop
  RustCord runs through XWayland, and its windows are what sharing sees (sharing needs
  libX11, libXext and libXrandr, which every desktop has).
- RustCord has a notification-area icon, and closing the window leaves it running there, as
  Discord does (turn that off in System → General → Minimize RustCord to System Tray). KDE, XFCE
  and Cinnamon show the icon out of the box; on GNOME, install the AppIndicator extension first.
- Desktop notifications work on Linux too, through the freedesktop Notifications service
  (`org.freedesktop.Notifications`) — the popup is shown and styled by your notification
  daemon (dunst, mako or your desktop shell), exactly as Vesktop's are, and clicking it
  brings RustCord up on that DM or mention. Turn them on or off in
  **Settings → Notifications** ("Enable Desktop Notifications").
- New on Linux, so please [report problems](https://github.com/VRonGitHub/RustCord/issues).
  Check your download with `sha256sum -c RustCord-<version>-linux-x86_64.tar.gz.sha256`.

**macOS (experimental):** download **`RustCord-<version>-macos-universal.dmg`**, open it and drag
RustCord into Applications. One app for Apple Silicon and Intel Macs, macOS 11 or newer.

- It isn't notarized by Apple, so macOS blocks the first start: try to open it once, then choose
  **System Settings → Privacy & Security → Open Anyway**. (Or in Terminal:
  `xattr -dr com.apple.quarantine /Applications/RustCord.app`.)
- After an update macOS may ask whether RustCord can use its saved login in your Keychain:
  **Always Allow**. It asks for the microphone in your first call.
- Chat, voice calls, Rich Presence and the unread badge on the Dock icon work; Go Live screen
  sharing, video attachments, desktop notifications and spell checking are Windows-only for
  now. The camera is experimental on macOS: turn it on in **Settings → Experimental → Cameras
  on macOS** (macOS asks for camera access the first time).
- New on macOS, so please [report problems](https://github.com/VRonGitHub/RustCord/issues).
  Check your download with `shasum -a 256 -c RustCord-<version>-macos-universal.dmg.sha256`.

<a id="highlights"></a>
## ⚡ Highlights

- 🪶 **Light:** one native process, idling around 50 MB of RAM in the background and well under 1% CPU.
- 🚀 **Fast:** your servers are on screen about a third of a second after you start it.
- 🎨 **Looks like Discord:** Discord's layout, icons, font, colours, Nitro gradient themes and menus, rebuilt natively.
- 🎙️ **Voice, video and Go Live:** calls with noise suppression and echo cancellation, camera, screen sharing up to 60 fps, soundboard.
- 🧩 **Rencord:** a built-in mod system with ports of popular Vencord plugins, plus Vencord/BetterDiscord themes.
- 🔒 **Private:** no telemetry, no tracking calls, your token stays in your system's credential store.
- 🖥️ **Windows, Linux and macOS:** a Windows installer, and experimental Linux and macOS builds.

<a id="showcase"></a>
## ✨ Showcase

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/themes.png" alt="The same chat in four Nitro colour themes"><br><sub><b>Every Nitro colour theme</b>: Chroma Glow, Neon Nights, Hexagon, Sunset and more</sub></td>
    <td width="50%"><img src="docs/screenshots/process-viewer.png" alt="The Process Viewer"><br><sub><b>Process Viewer:</b> see exactly what RustCord uses</sub></td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/emoji-picker.png" alt="The emoji picker"><br><sub><b>Emoji, GIF and sticker pickers</b> with search and favourites</sub></td>
    <td>
      <img src="docs/screenshots/profile.png" width="48%" alt="A profile card">
      <img src="docs/screenshots/message-menu.png" width="40%" alt="The message menu"><br>
      <sub><b>Profile cards and message menus</b> laid out like Discord's</sub>
    </td>
  </tr>
</table>

<sub>Screenshots are from demo mode (`--demo`), which runs with simulated servers and no account.</sub>

<a id="benchmarks"></a>
## 📊 Benchmarks

Measured with RustCord 0.4.36 (release build) on Windows 11, logged in to a real account:

| | RustCord |
| --- | --- |
| Processes | **1** (plus WebView2 only while you log in) |
| RAM, idle in the background | **~50 MB** working set, ~250 MB private |
| CPU, idle | **0.2–1 %** of one core |
| Account on screen after start | **~0.35 s** |
| Installer download | **~18 MB** |

The official app and Electron-based clients run a full Chromium browser with several processes.
Compare them yourself in Task Manager, or open RustCord's **Settings → Performance → Process Viewer**, which
shows what RustCord uses, live.

<a id="quick-start"></a>
## 🛠️ Quick Start (build from source)

RustCord builds on Windows with Rust 1.98 or newer and the MSVC toolchain (Rust's default there).

**1. Install the tools** (once), in PowerShell:

```powershell
winget install -e --id Rustlang.Rustup
winget install -e --id Git.Git
winget install -e --id Kitware.CMake
winget install -e --id LLVM.LLVM
winget install -e --id NASM.NASM
winget install -e --id Microsoft.VisualStudio.2022.BuildTools --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
```

- [Rust](https://rustup.rs). Already have it? Run `rustup update`.
- [Git](https://git-scm.com), to get the code.
- [CMake](https://cmake.org), which builds Opus, the voice codec, and BoringSSL. The copy that
  comes with the Build Tools isn't enough: the build only finds the one in a full Visual Studio.
- [LLVM](https://llvm.org) and [NASM](https://nasm.us), for BoringSSL: the TLS library that
  RustCord's connection to Discord is made with, so that it looks like the browser it names. LLVM
  gives its Rust bindings (libclang), NASM its assembly.
- The [Visual Studio C++ Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/)
  with the "Desktop development with C++" workload: Rust links with them, and they compile Opus
  and OpenH264. Visual Studio with that workload works too.

NASM's installer doesn't add it to PATH, so add it (it installs for your user, in
`%LOCALAPPDATA%\bin\NASM`; older versions in `%ProgramFiles%\NASM`):

```powershell
[Environment]::SetEnvironmentVariable("Path", [Environment]::GetEnvironmentVariable("Path", "User") + ";$env:LOCALAPPDATA\bin\NASM", "User")
```

Then open a new terminal, so it finds them. `cargo --version`, `cmake --version` and
`nasm -v` should all answer. NASM also gives OpenH264, the software video codec for Go Live and
cameras, its fast assembly.

**2. Get the code and run it:**

```powershell
git clone https://github.com/VRonGitHub/RustCord.git
cd RustCord
cargo run --release -- --demo   # demo with simulated servers, no account needed
cargo run --release             # log in with your Discord account
```

The first build compiles about 490 crates: 7 minutes on a 6-core Intel i5-8400, and about 2 GB
in `target`. Later ones only rebuild what changed. The program ends up in
`target\release\rustcord.exe`, which you can run directly from then on.

**3. Optional: build the installer.** `build-installer.cmd` builds everything in release mode and
writes `dist\RustCordSetup-<version>.exe` with its `.sha256`.

<details>
<summary><b>Building on Linux</b></summary>

Install Rust with [rustup](https://rustup.rs) (distributions' own Rust packages are often older
than 1.98), Git and the development libraries:

```sh
# Ubuntu 22.04+ / Debian 12+
sudo apt install build-essential pkg-config cmake nasm clang libclang-dev libwebkit2gtk-4.1-dev libgtk-3-dev \
  libasound2-dev libdbus-1-dev libxdo-dev
# Fedora
sudo dnf install gcc gcc-c++ pkgconf-pkg-config cmake nasm clang-devel webkit2gtk4.1-devel gtk3-devel \
  alsa-lib-devel dbus-devel libxdo-devel
# Arch
sudo pacman -S --needed base-devel cmake nasm clang webkit2gtk-4.1 gtk3 alsa-lib dbus xdotool
```

Then build it, and pack it if you like:

```sh
cargo run --release -- --demo         # try it straight away
cargo build --release                 # the program: target/release/rustcord
sh packaging/linux/package.sh         # dist/RustCord-<version>-linux-x86_64.tar.gz
```

`.github/workflows/linux.yml` is the exact recipe GitHub uses for the releases, on Ubuntu 22.04.

</details>

<details>
<summary><b>Building on macOS</b></summary>

Install Rust with [rustup](https://rustup.rs), Git and the Xcode Command Line Tools
(`xcode-select --install`), plus CMake (`brew install cmake`; on an Intel Mac optionally
`brew install nasm` too, for OpenH264's fast assembly), then build it:

```sh
cargo run --release -- --demo         # try it straight away
cargo build --release                 # the program: target/release/rustcord
```

`packaging/macos/package.sh` turns an Apple Silicon and an Intel build into
`dist/RustCord-<version>-macos-universal.dmg`; `.github/workflows/macos.yml` is the exact recipe
GitHub uses for the releases, and starts the app on a Mac to check it.

</details>

<details>
<summary><b>Good to know</b></summary>

- `cargo test --workspace` runs about 500 unit tests.
- `cargo run` and `cargo build` at the root are about RustCord itself; the Windows installer is
  built only by `build-installer.cmd` (or `-p rustcord-setup`).
- A build from source has no RustCord badge registry unless you give it one: set
  `RUSTCORD_REGISTRY_URL` to its address before building (`server/README.md` explains how to run
  your own). Everything else works the same.
- Debug builds (`cargo run` without `--release`) work but are slower, and they enable the
  developer switches (`RUSTCORD_DEV_*`, `RUSTCORD_DUMP_*`); release builds compile those out
  unless you pass `--features dev-hooks`.

</details>

<a id="build-problems"></a>
<details>
<summary><b>If the build fails</b></summary>

- **"is `cmake` not installed?"**: CMake is missing, or the terminal was open before it was
  installed. Install it (step 1) and open a new terminal.
- **"linker `link.exe` not found"**: the Build Tools are missing the "Desktop development with
  C++" workload. Add it in the Visual Studio Installer (**Modify**).
- **A package "requires rustc 1.98"** (or newer): your Rust is older. Run `rustup update`.
- **btls-sys: "Unable to find libclang"** or **"No CMAKE_ASM_NASM_COMPILER could be found"**:
  LLVM or NASM is missing (step 1), or the terminal was open before they were installed. On
  Windows, NASM must be on PATH (step 1's last line); `LIBCLANG_PATH` can point at LLVM's `bin`
  folder if it lives somewhere else.
- **Windows, with a `-gnu` toolchain** (`rustup show` lists `x86_64-pc-windows-gnu`): RustCord is
  built with MSVC. `rustup default stable-msvc` switches to it.
- **Linux, "The system library `…` required by crate `…` was not found"**: one of the development
  libraries above is missing; the message names it (`webkit2gtk-4.1`, `gtk+-3.0`, `alsa`…).
- **NASM installed after a first build**: OpenH264 isn't rebuilt by itself. Run
  `cargo clean --release -p openh264-sys2` once.
- **Out of disk space**: the build fills `target` (about 2 GB for a release build; debug builds and tests add their own). `cargo clean`
  empties it.

Still stuck? [Report it](https://github.com/VRonGitHub/RustCord/issues/new?template=bug_report.yml)
(area "Building from source") with the end of the build's output.

</details>

<a id="features"></a>
## 📋 Features

<details open>
<summary><b>💬 Chat</b></summary>

- Live messages with resume and reconnect; history loads as you scroll up and keeps your place
- Sending, replies (with a ping toggle), editing (↑ edits your last message), deleting, typing indicators
- Discord markdown: bold, italics, underline, strike, spoilers, quotes, lists, headings, subtext,
  masked links, mentions, custom emoji, `<t:…>` timestamps, and code blocks highlighted in
  Discord's colours (Rust, JS/TS, Python, the C family, Lua, shell, SQL, JSON/YAML/TOML, CSS, diff, HTML)
- Images, files, embeds, stickers, forwarded messages, polls, and an audio player for attachments
- Emoji (Twemoji, jumbo emoji), reactions, and emoji, GIF and sticker pickers
- Uploads by button, drag and drop or paste (screenshots, copied pictures and files)
- Discord's message menu and hover toolbar, the red NEW line and the "new messages since…" bar
- Forum channels, threads and the Threads list

</details>

<details>
<summary><b>🏠 Servers, DMs and friends</b></summary>

- Servers with folders, categories and per-channel permission checks, so hidden channels stay hidden
- DMs and group DMs, unread state and mention badges synced with Discord
- Friends page (online, all, pending, blocked), quick switcher, invites, muting and notification levels
- Remembers where you were in every server and chat, also after a restart
- Desktop notifications, and a tray icon: closing the window leaves RustCord running there, as in
  Discord (System → General → Minimize RustCord to System Tray)
- Opens on the monitor, at the place and size it was closed at (Windows)

</details>

<details>
<summary><b>🎙️ Voice and video</b></summary>

- Voice channels and calls: mute, deafen, devices, volumes, Voice Isolation (noise suppression),
  echo cancellation (WebRTC's AEC3), ping stats and automatic rejoin
- Per-person volume (0–200 %) and local mute, plus server mute, deafen and disconnect with permissions
- Camera video in calls
- Go Live: share a screen or window at 720p, 1080p or source quality, 15–60 fps, with audio
  (Windows 10 version 2004 or newer, or Linux through X11/XWayland with the desktop's
  sound); watch other people's streams, up to four at once, each
  playing in its tile, or one on the stage with the call below it
- Soundboard: every server's sounds and Discord's, and you hear the ones others play
- End-to-end encrypted calls (Discord's DAVE protocol)

</details>

<details>
<summary><b>👤 Profiles and presence</b></summary>

- Profile cards and full profiles: banners, badges, pronouns, bios, roles, mutual friends and servers, connections
- Names in role colours, role icons, server tags, avatar decorations, nameplates
- Statuses, custom statuses and activities; set your own from the account menu
- Rich Presence: games that support Discord's RPC show up as your activity
- Spotify: see what friends are playing, a Spotify controller and Listen Along

</details>

<details>
<summary><b>🎨 Look and feel</b></summary>

- Discord's Dark, Ash and Onyx themes, your account's Nitro client theme and every Nitro gradient preset
- Discord's font (gg sans), icons and layout sizes, including a resizable sidebar
- Vencord and BetterDiscord themes through [Rencord](#rencord)

</details>

Not yet: Activities, and bookmarks, reminders and apps (no public API for them).

<a id="rencord"></a>
## 🧩 Rencord

Rencord is RustCord's own client-mod system, inspired by Vencord. Vencord plugins patch Discord's
web code, which RustCord doesn't have, so they can't run as they are. Rencord gives plugins
native hooks at the same points instead, and popular plugins are ported to them by hand.

| Plugin | Vencord equivalent | What it does |
| --- | --- | --- |
| MessageLogger | MessageLogger | Keeps deleted messages (red text or overlay) and shows edit history. Ignore lists for users, channels and servers. |
| ClearURLs | ClearURLs | Strips tracking parameters (`utm_*`, `fbclid`, `si`, Amazon `/ref=`, …) from links before they're sent. Custom rules supported. |
| MessageSelect | (none) | Hold Ctrl + Shift to select several messages at once. |
| SilentTyping | SilentTyping | Others don't see "is typing…" from you. |
| NoReplyMention | NoReplyMention | Replies start with "@" off, so they don't ping the author unless you turn it on. Ignore list for channels. |
| TextReplace | TextReplace | Your own `find => replace` rules, run on your messages before they're sent (and edits, if you like). |
| SendTimestamps | SendTimestamps | Write `HH:MM` in a message and it becomes a live Discord timestamp for today, or tomorrow if the time has passed. |
| MemberCount | MemberCount | How many people a server has, and how many are online, in its server-list tooltip and at the top of the member list. |
| PlatformIndicators | PlatformIndicators | Which devices people are on (desktop, mobile, web or console), beside their names in the member list, DMs and chat. |
| AnonymiseFileNames | AnonymiseFileNames | Files you upload get a new name (random letters, one you choose, or the time), keeping the extension and spoiler mark. |
| Unindent | Unindent | Code blocks you send or edit lose the indentation every line shares. |
| ReverseImageSearch | ReverseImageSearch | "Reverse Image Search" in a picture's message menu opens it in Google Lens, Yandex, TinEye, Bing, SauceNAO or IQDB. |
| Translate | Translate | "Translate" in a message's menu opens its text in Google Translate, in your language. RustCord itself sends nothing. |
| SilentMessageToggle | SilentMessageToggle | While it's on, your messages go out silently, like `@silent`. |
| ReadAllNotificationsButton | ReadAllNotificationsButton | "Read All" under Home marks every server as read. |
| ShowMeYourName | ShowMeYourName | Usernames beside (or instead of) nicknames in chat. |
| TypingIndicator | TypingIndicator | Dots after a channel's name while someone types in it; who, in the tooltip. |
| CallTimer | CallTimer | "Connected for 1:02:03" in the Voice Connected panel. |
| AlwaysTrust | AlwaysTrust | Links to other sites open without the "Leaving RustCord" prompt. Off unless you switch it on. |
| NoBlockedMessages | NoBlockedMessages | Messages from people you've blocked (and, if you like, ignored) aren't shown, and don't count as missed. |
| BetterNsfwTag | (none) | An NSFW badge after the name of age-restricted channels. |
| GameActivityToggle | GameActivityToggle | A button beside Mute and Deafen that turns "Share my activity" on and off. |

Plugins are switched on and configured in **⚙ → Rencord Plugins**. A plugin that crashes is
turned off instead of taking RustCord down.

**Themes:** ⚙ → **Themes** takes a Vencord/BetterDiscord theme URL or a local `.css` file, plus
QuickCSS. Rencord resolves the theme's CSS variables and maps its colours onto RustCord. The font
a theme names (`font-family` on `*`, `body` or `:root`, or `--font-primary` / `--font-code`) is
used when it's installed on the PC; layout rules and background images don't carry over.

<details>
<summary><b>Writing a plugin</b></summary>

Implement `rencord::Plugin` in `crates/rencord/src/plugins/` and register it in
`plugins::builtin()`. Every hook has a no-op default:

```rust
pub struct NoReplyMention;

impl Plugin for NoReplyMention {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "NoReplyMention",
            name: "NoReplyMention",
            description: "Don't ping people when replying.",
            authors: &["you"],
            vencord_equivalent: Some("NoReplyMention"),
            default_enabled: false,
        }
    }

    fn before_send(&mut self, _cx: &Cx, msg: &mut OutgoingMessage) -> bool {
        if msg.message_reference.is_some() {
            msg.allowed_mentions = Some(AllowedMentions {
                parse: vec!["users".into(), "roles".into(), "everyone".into()],
                replied_user: false,
            });
        }
        true // return false to cancel sending
    }
}
```

Hooks: `before_send`, `before_edit`, `message_create`, `message_update`, `message_delete`,
`typing`, `message_actions` / `run_message_action` (context menu), `start` and `stop`. Settings
are declared with `SettingDef::{bool, text, select}` and RustCord draws their UI.

</details>

<a id="privacy"></a>
## 🔒 Privacy and security

- **Logging in** happens on Discord's own login page (password, 2FA, captcha, QR code, passkey),
  shown in an embedded browser (WebView2 on Windows, WebKitGTK on Linux, WebKit on macOS) and
  closed as soon as you're in. RustCord only receives the session token, keeps it in Windows
  Credential Manager, your Linux desktop's keyring or the macOS Keychain, and only ever sends it
  to discord.com.
- **No telemetry:** RustCord sends none and doesn't call Discord's tracking endpoints.
- **Blending in:** it presents itself to Discord as Discord's own web client, and paces its
  requests like it, because clients that stand out risk being flagged by Discord's anti-spam.
  That includes your PC's language and time zone, which Discord's login page sends anyway: a
  login that changes them a second after sign-in is one Discord ends.
- **Local data:** so your account opens instantly, a snapshot of it (servers, channels, DMs,
  friends, read states; never the token) and the newest messages of recently opened channels
  are kept in `%LOCALAPPDATA%\RustCord`, encrypted for your Windows account, and deleted when
  you log out. On Linux they're in `~/.cache/rustcord`, on macOS in
  `~/Library/Caches/dev.RustCord.RustCord`, in a folder only your user can open, but not
  encrypted there yet.

<details>
<summary><b>Everything RustCord connects to</b></summary>

- discord.com and Discord's CDN
- jsDelivr, for the Twemoji images (it sees your IP address and which emoji are drawn)
- the hosts of images, link previews and media players in messages (YouTube, Spotify, Twitch,
  Tenor and so on), as Discord's own client does, and hCaptcha when Discord asks for a captcha
- any theme URL you enter
- Spotify's Web API, for the Spotify controller and Listen Along, with the Spotify token
  Discord keeps for your connected account
- the RustCord registry, **only if you turn on** Settings → Data & Privacy → **Show that I use
  RustCord** (off by default). RustCord then says hello every few minutes with a SHA-256 of
  your user ID, which is what the RustCord badge is made from, and asks about the profiles you
  open in the same form. The registry stores no IDs, but anyone who already knows an ID can ask
  whether that person uses RustCord and when they were last seen.
- GitHub (api.github.com and its release downloads), for automatic updates: an installed
  RustCord on Windows asks for the latest release a minute after it starts and every 6 hours,
  unless you turn them off in Settings → About. It sends nothing about you or your account.

</details>

<details>
<summary><b>💾 What the installer does</b></summary>

It installs for your Windows account only, without administrator rights, into
`%LOCALAPPDATA%\Programs\RustCord`, with a Start menu shortcut, an optional desktop shortcut and
an entry in **Settings → Apps → Installed apps**. A newer installer updates RustCord in place
and keeps your settings and login; it warns before replacing a newer version with an older one.

Its last page asks whether to **keep RustCord up to date automatically** (ticked by default; also
under **Settings → About**). An installed RustCord then looks for a new release on GitHub a minute
after it starts and every 6 hours, downloads its installer, checks it against the published
SHA-256 and installs it silently for the next start; a green **Update Ready!** button in the title
bar restarts into it.

Uninstalling removes the program, its shortcuts and its Installed apps entry. Your settings and
login stay unless you tick **Also delete my settings, cache and saved login**.

For scripts: `RustCordSetup.exe /S [--dir <folder>] [--no-desktop] [--no-launch]
[--auto-update | --no-auto-update]` installs silently, and `rustcord-uninstall.exe /S [--delete-data]`
removes it.

</details>

<a id="architecture"></a>
## 🏗️ Architecture

| Folder | What's in it |
| --- | --- |
| `apps/rustcord` | The desktop app: UI (egui), account store, background network thread, demo mode |
| `apps/setup` | The Windows installer and uninstaller |
| `packaging/linux` | The Linux package: desktop entry, install script, packing script |
| `packaging/macos` | The macOS app bundle and .dmg, and the smoke test GitHub runs on it |
| `crates/discord` | Discord's data models, REST client with rate-limit pacing, gateway |
| `crates/voice` | Voice calls, camera and Go Live, with end-to-end encryption |
| `crates/rencord` | Plugin API, built-in plugins and the theme translator |
| `crates/vendor` | egui's window loop, renderer and text engine, patched so text looks as it does in Chrome and a frame that changes nothing isn't drawn |
| `server` | The optional registry behind the RustCord badge (a Cloudflare Worker) |

<a id="faq"></a>
## ❓ FAQ

<details>
<summary><b>Can I get banned for using RustCord?</b></summary>

Any third-party client is against Discord's Terms of Service, so it's possible. RustCord does
what it can to look like Discord's own web client: the same identity, the same request pacing
and no automation. It can't make guarantees, though.

</details>

<details>
<summary><b>Is my token safe?</b></summary>

You log in on Discord's own page. RustCord stores the token in Windows Credential Manager (on
Linux, your desktop's keyring; on macOS, the Keychain), sends
it only to discord.com, never writes it to its logs or cache, and has no server of its own that
ever sees it.

</details>

<details>
<summary><b>Does it run on macOS or Linux?</b></summary>

Both, as experimental builds (see [Downloads](#downloads)), macOS on Apple Silicon and Intel.
Go Live and the camera work on Windows and Linux (Linux reads screens, windows and cameras
through X11/XWayland and V4L2, with the desktop's sound in the share); on macOS
there is also no video attachment playback, no desktop notifications and no spell checking
yet, and its camera can be tried as an experiment (Settings → Experimental → Cameras on
macOS).

</details>

<details>
<summary><b>There's a black bar at the top and clicks land below the pointer</b></summary>

Some older graphics drivers (often Intel HD Graphics on Windows) draw a window without Windows'
frame in the wrong place. RustCord checks for this when it starts and switches to Windows' own
title bar by itself; you can also switch it in Settings → System → Use Windows' Title Bar.

</details>

<details>
<summary><b>Can I use my Vencord plugins?</b></summary>

Not directly. Vencord plugins patch Discord's web code, which RustCord doesn't have. Popular
ones are ported to [Rencord](#rencord) by hand, and Vencord/BetterDiscord themes work for colours.

</details>

<details>
<summary><b>Why does it look exactly like Discord?</b></summary>

That's the point: the same Discord you know, without the browser underneath. Sizes, colours,
icons and behaviour are taken from Discord's web client and rebuilt natively.

</details>

## 🤝 Contributing

Bug reports, ideas and pull requests are welcome: open an
[issue](https://github.com/VRonGitHub/RustCord/issues) to start. Before a pull request, please
run `cargo test --workspace` and `cargo clippy --workspace`. By contributing you agree that your
contribution is released under the project's licence.

Found a security problem? Please [report it privately](https://github.com/VRonGitHub/RustCord/security/advisories/new)
instead of opening an issue (see [SECURITY.md](SECURITY.md)).

## ⭐ Star History

<a href="https://star-history.com/#VRonGitHub/RustCord&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=VRonGitHub/RustCord&type=Date&theme=dark">
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/svg?repos=VRonGitHub/RustCord&type=Date">
    <img alt="Star history of RustCord" src="https://api.star-history.com/svg?repos=VRonGitHub/RustCord&type=Date">
  </picture>
</a>

## 📜 License

RustCord is released under the [PolyForm Noncommercial License 1.0.0](LICENSE):

- ✅ Use it, change it and share it for free, for anything noncommercial.
- ✅ Credit is required: every copy and every project built on RustCord's code must keep this line:
  `Required Notice: Copyright (c) 2026 VRonGitHub (https://github.com/VRonGitHub/RustCord)`
- ❌ No commercial use: you may not sell RustCord or a version of it, or use it to make money.

The voice crate (`crates/voice`) is adapted from an MIT-licensed project and stays under
MIT OR Apache-2.0 (see its [NOTICE](crates/voice/NOTICE.md)). Third-party code and assets keep
their own licences: see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). Discord's name, logo,
artwork and fonts belong to Discord Inc. and its licensors and aren't covered by RustCord's licence.

<div align="center">
<sub>Made with 🦀 and Rust. Not affiliated with Discord Inc.</sub>
</div>

---

## Maintainers — this fork (Linux)

This copy is maintained as `aokiji6967-design/gravecord` on GitHub
(upstream: `VRonGitHub/RustCord`, version 0.4.48 + Linux patches:
GStreamer inline video, GIF picker `media_format=gif` off-Windows,
system-font fallbacks incl. math letters, voice-member Move/Disconnect).

**Working rules for this fork**

1. **Never compile on the maintainer's machine** (low-RAM device used for
   everything else). All builds run on GitHub Actions
   (`.github/workflows/linux.yml`); locally we only download the run
   artifact, verify its `.sha256`, run `install.sh`, and relaunch.
2. **Push via git over HTTPS** as user `aokiji6967-design`
   (`aokiji6967-design@users.noreply.github.com`) to
   `github.com/aokiji6967-design/gravecord`, branch `main`, authenticated
   with a personal access token supplied through a local `GIT_ASKPASS`
   helper (`/tmp/ap.sh`, mode 700, **not in this repo** — the token itself
   is never committed; it lives only in the maintainer's private notes).
3. **Track every build:** note the commit SHA and the Actions run ID,
   wait for the Linux run to go green, install its artifact, verify on
   device (log lines, screenshot), and record the result in the
   maintainer's project README before calling the change done.

Fixed 2026-12-13 (commit `045999f`, Linux build run `49081641286`, artifact
installed): Linux inline video failed with "couldn't assemble the pipeline"
(`apps/rustcord/src/video_player.rs`) because the GStreamer audio branch
asked for `audio/x-raw,format=F32` — GStreamer 1.x format names carry the
byte order (`F32LE`/`F32BE`) — so `audioconvert` never linked and every
video with a sound track broke. The filter then used the target's byte
order, and each pipeline assembly error names the step that failed.

Follow-up (commit `dc377e9`, Linux build run `49084747204`): the sound was
late and could stick, because the app queued it and paced it a second time
against the picture. It now goes through a real GStreamer audio sink
(`pulsesink`/`pipewiresink`/`alsasink`/`autoaudiosink`), which provides the
pipeline clock and reports its device latency, so picture, sound, pause and
seek all run off one clock; mute is the sink's own switch.

Linux desktop notifications (commits `f6664b8`/`7f583de`/`4fa1e47`, Linux
build run `49136496951`, artifact `16685468888` installed): a DM/mention
popup is the freedesktop `Notify` call on the session bus (`zbus`, app name
`RustCord`, themed `rustcord` icon, no actions/hints — the daemon, dunst
included, owns leaving it alone), so the popup carries no buttons and lives
or dies by the daemon's own rules, like Vesktop's. The app listens for
`NotificationClicked` on its own thread and joins the popup's default
action to the same channel-jump as a Windows balloon click; that listener
starts whether or not an AppIndicator tray icon could register (no icon on
GNOME without the extension, notifications still work). The Notify call
runs on a side thread behind a cached session connection — a missing or
hung daemon warns in the log instead of stalling the UI thread.
