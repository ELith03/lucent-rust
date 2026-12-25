# <img src="assets/lucent.png" width="48" height="48" align="center" alt=""> Lucent Rust

An ultra-lightweight, pure-Rust **Liquid Glass** floating dock and Quick Control Center for Windows 11.

Built directly on Win32, DWM, WASAPI, WinRT, and WinHTTP — with **no Electron, no WebView2, no browser engine, and a single crate (`windows-sys`)**. Runs in **~1.7–3.5 MB Private Working Set RAM** (~0.0% idle CPU), and ships as a single **~1.35 MB** portable `.exe` (with an optional 1-click [**Lucent Media Bridge**](https://chromewebstore.google.com/detail/fnpnegkckcfhlimcnppdppodkoolmmgc) Chrome Web Store companion extension).

[![Build Windows Release](https://github.com/ELith03/lucent-rust/actions/workflows/build.yml/badge.svg)](https://github.com/ELith03/lucent-rust/actions/workflows/build.yml)
[![Latest Release](https://img.shields.io/github/v/release/ELith03/lucent-rust?color=0A84FF)](https://github.com/ELith03/lucent-rust/releases/latest)
[![Chrome Web Store](https://img.shields.io/badge/Chrome%20Web%20Store-Lucent%20Media%20Bridge-4285F4?logo=googlechrome&logoColor=white)](https://chromewebstore.google.com/detail/fnpnegkckcfhlimcnppdppodkoolmmgc)
[![License: MIT](https://img.shields.io/badge/License-MIT-3D4456.svg)](LICENSE)

>**Disclaimer:**
> - **RAM usage.** Lucent Rust keeps the built-in Windows taskbar (`explorer.exe`) loaded in memory while it’s hidden so it can be restored immediately. The dock adds about **4 MB** of RAM usage, compared with the **150–300 MB** typical of Electron or WebView2 docks.
> - **Restore the taskbar and reopen the dock.** Press `Ctrl + Alt + Shift + R` to restore the Windows taskbar, or right-click the dock’s Start button and select **Exit Lucent Rust**. To reopen the dock, double-click `lucent-rust.exe` or search for **Lucent Rust** in the Start menu if you have a shortcut.
> - **Auto-start at sign-in.** Auto-start is off by default. To enable it, right-click the dock’s Start button and select **Instant Auto-Start on Login**. A checkmark confirms it’s enabled. Select it again to turn it off.

## Download

### [Download `lucent-rust.exe` — Latest Release](https://github.com/ELith03/lucent-rust/releases/latest)

**Windows 11 (64-bit) · Single portable binary (~1.35 MB) · ~1.7–3.5 MB RAM · Zero installer required**

[All releases & SHA-256 checksums](https://github.com/ELith03/lucent-rust/releases) · [Install **Lucent Media Bridge** on Chrome Web Store (Chrome / Edge / Brave)](https://chromewebstore.google.com/detail/fnpnegkckcfhlimcnppdppodkoolmmgc)

Download `lucent-rust.exe`, place it in any folder you want to keep, and double-click to run. It immediately replaces the native taskbar non-destructively and restores it cleanly on exit, sign-out, or `Ctrl + Alt + Shift + R`.

<p align="center">
  <img src="docs/previews/showcase.png" alt="Lucent Rust floating Liquid-Glass dock with Quick Control Center, inline Wi-Fi picker, and built-in Internet Speed Test" width="880">
</p>

## Why build this in pure Rust?

Most modern Windows docks wrap Chromium or WebView2, quietly consuming 150–400 MB of RAM just to draw a row of icons. **Lucent Rust** takes inspiration from the Liquid Glass aesthetic of [Lucent](https://github.com/Ayoub-Yone/Lucent) and implements the entire renderer, compositor, audio/power/wireless controls, and speed test natively in Rust:

| Metric | Lucent Rust |
| --- | --- |
| Private Working Set RAM | **~1.7 – 3.5 MB** *(auto-frees popup surfaces, lazy-loads `gdiplus.dll` on-demand, trims cold startup pages)* |
| Idle CPU usage | **0.0%** *(event-driven hooks, 0 Hz pinned-idle sleep, cached glass surfaces)* |
| Binary size | **~1.35 MB** standalone `.exe` |
| External runtime | **None** (uses built-in Windows APIs only) |
| Crate dependencies | **1** (`windows-sys`) |

## Get started

1. **Run:** launch `lucent-rust.exe`. Your native Windows taskbar is hidden automatically without modifying system files.
2. **Pin & arrange apps:** on the first launch with Windows taskbar pin import, Lucent copies your Windows pins into the dock and keeps your existing dock pins. After that, manage dock pins directly in Lucent. Drag `.exe` / `.lnk` shortcuts onto the dock to pin them, or click-and-hold (or touchpad double-tap-and-hold) any dock icon to reorder it.
3. **Pin or auto-hide the dock:** click the small **Yellow / Green pin tab** protruding above the divider between the Clock and Show Desktop — **Yellow** = Auto-Hide (reveals only when your cursor hits the bottommost pixel of the screen), **Green** = Always Visible — or right-click the dock → **Pin Dock (Always Visible)** (you can also hide the top pin tab via **Show Top Pin Tab**).
4. **Instant auto-start (optional):** right-click the dock → **Instant Auto-Start on Login** to register a zero-delay Windows Scheduled Task (`LucentRustInstantStart`) so the dock appears before the native taskbar can flash on boot.
5. **Show or restore the Windows taskbar:** press **`Ctrl + Alt + Shift + R`** at any time, right-click the dock → **Windows Taskbar: Visible (Ctrl+Alt+Shift+R)**, or run `lucent-rust.exe --restore-taskbar`.

<p align="center">
  <img src="docs/previews/power-and-bluetooth.png" alt="Lucent Rust Battery and Power popup with brightness slider, Energy Saver, Night Light, expanded Quick Controls drawer, and Bluetooth audio controls" width="880">
</p>

<p align="center">
  <img src="docs/previews/calendar-and-focus.png" alt="Lucent Rust Custom Calendar with unlimited timed reminders, floating Liquid-Glass alarm popup, compact custom-time Focus strip, and Clock & Reminders settings" width="880">
</p>

<p align="center">
  <img src="docs/previews/ai-monitor-usage-osd.png" alt="Lucent Rust Dynamic-Island Floating Top Media Pill with auto-fit widescreen thumbnail, live synced lyrics, Pro Controls gear, Dynamic AI Limit Monitor, Screen Time Today tracker, and Floating Num Lock OSD Pill" width="880">
</p>

<p align="center">
  <img src="docs/previews/media-pill-settings.png" alt="Lucent Rust Floating Media Pill Speed drawer (0.5x-5.0x), Adaptive Side-Docked Vertical Edge Capsule, and Media Pill Preferences with Browser Bridge status" width="880">
</p>

## What it does

| Feature | Details |
| --- | --- |
| **Liquid-Glass Floating Dock, Themes & Multi-Monitor** | Soft Liquid-Glass pill with 135° prismatic specular rim, **5 Glass Themes** (*Obsidian Dark*, *Midnight Blue*, *Emerald Slate*, *Frosted Graphite*, and dynamic *Windows Accent Tint* matching your DWM accent color), **Multi-Monitor support** (*Primary Monitor*, *Follow Active Cursor* with automatic Per-Monitor DPI scaling, or any fixed display), true damped harmonic **spring physics**, right-click **Dock Size** (`85%`–`130%`), strict 1-pixel bottom-edge auto-hide, and 0 Hz idle sleep when pinned or hidden |
| **Auto-Hide Corner Clock Overlay** | When the dock is unpinned and auto-hides, a subtle low-opacity, 100% click-through frosted clock pill cross-fades into the bottom-right corner — mirroring your exact dock time, weekday, date, Focus countdown, and DND settings with dual-contrast dark/light edge styling so it stays effortlessly readable over pure white, pitch black, or any wallpaper. Auto-hides when the dock appears or in fullscreen (`0 B` surface RAM when hidden) and toggles via Dock Menu → **Corner Clock (When Hidden)** |
| **Floating OSD Alert Pills** | Dynamic-Island-style frosted pill springs smoothly above the dock for ~1.4s on hardware **Volume / Mute**, **Brightness**, **Caps Lock**, **Num Lock**, **Charger plug/unplug** (even while auto-hidden), **Do Not Disturb**, **Energy Saver**, **Night Light**, **Keep Awake**, and **AI Quota Reset / Low-Quota** alerts — with atomic rapid-press coalescing, zero-CPU stationary hold timer, and an on-demand glass cache freed immediately on hide (`0 B` idle) |
| **Draggable Floating Media Pill, Side-Edge Capsule & Synced Lyrics** | Isle-style frosted **Floating Media Pill** that **auto-shows when your playing tab or player app is minimized or in the background** (or stays visible even when paused with **Always Show Media Pill**). **Draggable across the top edge** (with a magnetic center detent) and **magnetically docks to the Left or Right screen edge**, transforming into an ultra-slim **`48×114` Vertical Side-Docked Edge Capsule** (thumbnail, play/pause, live equalizer, vertical accent progress bar, 100% click-through outside the capsule) that smoothly expands inward on hover! Pulls **live auto-fit thumbnails** from Windows SMTC (trims black letterbox bars, preserves **16:9 widescreen** YouTube art and **1:1 square** album covers), softly tints the glass with the track's **dominant ambient color**, jumps straight to the running app/tab on click, displays **Live Time-Synced Lyrics** for songs (free no-auth LRCLIB API — `Off` / `Auto` / `Always On`, `0` network calls when off), and offers clean focused mini-drawers for **Playback Speed (`0.5x–5.0x`, `Max 2x/3x/4x/5x`)** and **Preferences (`⚙`)** |
| **Custom Document Picture-in-Picture ([Lucent Media Bridge](https://chromewebstore.google.com/detail/fnpnegkckcfhlimcnppdppodkoolmmgc))** | Optional 1-click Chrome / Edge / Brave Manifest V3 companion extension on the [**Chrome Web Store**](https://chromewebstore.google.com/detail/fnpnegkckcfhlimcnppdppodkoolmmgc) (`0` browser permissions requested, local-only `127.0.0.1:47621`, `0%` idle CPU, zero external traffic — also reachable via **`Get Extension`** in the Media Pill gear drawer). Unlocks **Custom Document Picture-in-Picture**: a resizable, always-on-top floating video window featuring a **GPU WebGL2 Trilinear Mipmap + CAS Sharpening** scaler (keeps `720p`/`1080p`/`4K` UI text crisp inside small PiP windows, 0% GPU when paused), **Live Auto-Fit `[CC]` Subtitles inside PiP** (automatically docks cleanly *below* the video when stretched vertically so 0% of the video is covered, or fits strictly inside the rendered video rectangle when stretched wide), **zero-grey-wash high-contrast center hover controls (`−10s` · `▶/⏸` · `+10s`)** readable on any video color, smooth 60 FPS scrubbing, in-PiP **Dynamic Quality Picker** (`8K`/`4K`/`2K`/`HD`/`480p`… + **`Auto`**), in-PiP **Playback Speed (`0.5x–5.0x`)**, exact tab jump, and **Auto-PiP on Minimize** |
| **Dynamic AI Limit Monitor** | Pure-Rust, on-demand (`0%` idle network & RAM) quota monitor for **ChatGPT / Codex** (`~/.codex/auth.json` + atomic rotated OAuth refresh-token persistence), **Antigravity** (`agy usage --json` isolated inside an **invisible Win32 Desktop (`CreateDesktopW`)** with agy's background self-updater disabled for that call (`AGY_CLI_DISABLE_AUTO_UPDATE`), so no terminal window can flash or steal focus, even on Windows 11 with Windows Terminal as the default console), **Claude** (`~/.claude/.credentials.json`), and **Grok / xAI API** (Management Key + Team ID). Starts clean with an interactive **Provider Setup** picker (`Detected` badges + 1-click **`Install`** / **`Login`**) and **Display Options** (*Dock Status Dot* ON by default; opt-in *Session Delta* `(-6% / +84%)` and *Burn-Rate Pace* `Chill / On Pace / Fast` badges OFF by default). Opens instantly in `0 ms` from local cache with **live local countdowns**, dynamically renders active rate-limit windows as clean unified **`% left`** fuel-gauge bars, shows a smart **Active-Pool status dot** + **live hover summary tooltip** (`AI Limits · Codex 54% · AGY 89%`) on the dock icon (automatically ignores `0%` exhausted weekly model groups and collapsed cards, and prioritizes whichever model pool you are actively burning), fires **zero-network Reset Celebration & Low-Quota OSD alerts**, and lets you **shrink/pause** individual provider cards so collapsed providers skip fetching completely |
| **Screen Time Today** | AFK-aware (pauses after 60s idle via `GetLastInputInfo`) active desktop time tracker with foreground-window caching (zero syscalls while focused app is unchanged) showing your Top 6 apps today with extracted icons, color-coded bars, exact duration, and `%` share |
| **Multi-Profile Chrome / Edge / Brave** | Detects per-profile `AppUserModelID` and live window `HICON` so separate signed-in browser profiles appear as distinct icons with their real profile picture badges; dragging profile `.lnk` shortcuts preserves `--profile-directory` arguments |
| **Native UWP & Store App Support** | Resolves `shell:AppsFolder\<AUMID>` for Windows 11 apps (Settings, Calculator, Photos, Store, etc.) for crisp auto-sized icons, pinning, and relaunching |
| **Multi-Window Picker, Live GPU Previews & Spring-Loaded Drag-and-Drop** | Hovering or clicking grouped apps (e.g., multiple RDP, Explorer, or Chrome windows) opens a stable window list with live DWM GPU thumbnails; single-window apps also show an interactive live preview card with a top-right `×` close button. Native COM **`IDropTarget`** drag-and-drop lets you drag any file, folder, image, URL, or text onto the dock (even waking it from auto-hide), hold **400 ms** on any running app icon (with a live 60 FPS progress bar & `"Hold to switch..."` pill) to automatically restore and raise that window — or open the Multi-Window Picker and hold **350 ms** on any specific window row (with live GPU preview) to raise it ready for your drop! Dropping `.exe`/`.lnk` shortcuts pins them seamlessly |
| **Inline Quick Control Center & Per-App Audio Mixer** | Split Wi-Fi and Bluetooth tiles (left toggles radio via WinRT, right `>` opens inline pickers), expandable `More` / subtle sea-green `Less` drawer (Airplane, Accessibility, Live captions, Hotspot, Nearby share, Cast, Project), dynamic **Now Playing** card, interactive WASAPI master volume slider, an inline **Audio & Mixer** sub-page (**Output Device Switcher** via `IPolicyConfig`, **Per-App Volume Mixer** sliders & mute buttons via `IAudioSessionManager2`, and one-click **Mic Mute**), and Settings gear |
| **Inline Wi-Fi Manager & Live Net Speed** | Live scan & refresh across active adapters, live **Network Throughput (`↓ / ↑`)** readout in the header, signal strength bars, one-click connect/disconnect, inline password prompt with `Ctrl+V` paste for unsaved secured networks, and right-click context menu (`Connect` / `Disconnect`, `Properties`, `Forget`) |
| **Native Bluetooth Audio & Device Battery %** | One-click connect & disconnect for paired Bluetooth audio devices via direct Kernel Streaming `IOCTL_KS_PROPERTY` (`KSPROPSETID_BTAUDIO`) + `IOCTL_BTH_DISCONNECT_DEVICE` (never disables audio drivers), plus live **Bluetooth Battery %** via Windows PnP (`DEVPKEY_Bluetooth_Battery`) |
| **Built-in Internet Speed Test** | Pure-Rust WinHTTP speed test (single shared session, strict HTTP 2xx validation, adaptive 64 KB–1 MB upload chunks) accessible from the Quick Control Center footer and the Wi-Fi sub-page header — shows a live hero readout plus **Download (`Mbps`)**, **Upload (`Mbps`)**, **Idle Latency (`ms`)**, and **Loaded Latency (`ms`)** |
| **Custom Calendar, Timed Reminders, Focus & Quick Tools** | Interactive Liquid-Glass calendar (mouse-wheel month switching, `Today` jump, exact day countdowns like `"In 11 days"`, and **unlimited scrollable checkable reminders** up to 160 chars with a right-edge scrollbar when >3 items). Includes a **Clock icon** flexible inline **Time Picker** (`Off`, `+5m`/`+15m`/`+30m`/`+1h`, exact `HH:MM` steppers + mouse-wheel scroll, plus inline typing like `"14:30 Standup"`), a **`>` Send** / green **`✓` Save** button, **full `Ctrl+A`/`C`/`X`/`V` editing** with tail-scrolling, **click-to-read multi-line viewer** for long notes, **inline pencil Edit**, and **double-click / right-click Copy** with a green **`Copied!`** toast. **Custom non-focus-stealing Liquid-Glass Reminder Alarm Popups** always appear even when DND is ON (`Done`, `Snooze +5m/10m/15m`, `Dismiss`, midnight grace window, optional chime, configurable placement), alongside **real Windows 11 Do Not Disturb** via `IQuietHoursSettings` (`WpnUserService` COM — genuinely silences Windows toasts and DND-aware apps like Telegram Desktop), quick `Win+N` Notifications, sleek **custom-time Focus strip** (`-`/`+` ±5m, scroll ±1m up to `180m`, DND toggle, live dock countdown), a bottom **symbol-only Quick Tools row** featuring an inline **Calculator & Unit Converter** (math + `16gb to mb`, `180cm to ft`, `100f to c`), an on-demand **Live Screen Color Picker (Eyedropper)** with an 11×11 pixel magnifier loupe & instant `#HEX` clipboard copy (`0 B` idle RAM), and 1-click **Quick Snip**, plus an inline **Clock & Reminders** settings sub-page |
| **Battery, Brightness, Keep Awake & Power Popup** | Live battery charge meter & ETA, hardware `\\.\LCD` brightness slider (drag or scroll), native **Energy Saver** (PowrProf), **Night Light** (CloudStore), and **Keep Awake ("Caffeine")** (`Off → 15m → 1h → Always` via `SetThreadExecutionState` with auto-expiry & OSD pill), plus 5 power actions (Sleep, Lock, Hibernate, double-click-confirm Restart & Shut down) |
| **Stacked Utility Columns (`^` / `>_` & AI Monitor / Screen Time) & Drives Strip** | Left stack opens **Hidden Icons & Mounted Drives** (top: compact symbol-based SSD/HDD/USB/pendrive storage strip with free-space bars, **bootable/installer USB detection**, hover volume/free-space tooltips, click-to-open in Explorer, and persistent **`More` / `Less`** expand state; bottom: hidden tray apps automatically upgrading monochrome-white tray silhouettes like Telegram to full-color app icons) and **Quick Terminal** (bottom: single-click PowerShell, double-click Admin, right-click picker); right stack opens **AI Limit Monitor** (top) and **Screen Time Today** (bottom) |
| **Centered System Health & Optimizer** | Double-click the **Start (Win) button** on the dock to open a centered Liquid-Glass **System Health & Optimizer** popup (`0 B` surface RAM & `0%` idle CPU when closed). Displays honest live **CPU %**, **Physical RAM**, **Commit Charge**, and live **Network Throughput (`↓ / ↑`)**, a 3-way native Windows 11 **Power Mode** switcher (*Efficiency · Balanced · Performance*, aware of Energy Saver), and **Top 5 Resource Apps** (single-syscall `NtQuerySystemInformation` with exact Task Manager `PrivateWorkingSetSize` + live ΔCPU %, RAM/CPU sort, and per-app `Eco` / `Trim` / graceful `×` controls). Always requires explicit confirmation via **`Confirm & Optimize`** with a clear in-panel disclaimer: safely moves idle background apps to Windows **Eco Mode** (E-cores + timer-resolution throttling), selectively trims cold RAM (`≥24 MB`, 60s cooldown), protects your **Active** foreground app (including UWP & full process tree), active **Audio/Mic** apps (WASAPI), and OS processes, **auto-restores** exact saved priority/QoS when you switch back, includes one-click **`Restore Eco`**, and offers an inline **Settings (`⚙`)** sub-page (including opt-in **Auto-Eco on Battery**, **Auto-Boost in Fullscreen**, and `>24h %TEMP%` cleanup) |
| **One-Click Self-Updater** | On-demand **Check for Updates...** in the Dock Menu (zero background polling) queries GitHub Releases over WinHTTP, verifies the **SHA-256** checksum natively via Windows CNG (`bcrypt.dll`), atomically swaps the `.exe`, detaches via `ShellExecuteW` (`--after-update`) with mutex handoff, cleans up `.old.exe`, and auto-relaunches seamlessly |
| **Live System Telemetry, Audio/Mic Indicators & Quick Search** | Zero-allocation 1 Hz CPU %, RAM %, Battery % (with charging bolt & Energy Saver leaf badges), WASAPI Volume % / Mute, live **Per-App Audio-Playing / Muted badges** on dock icons (with right-click **Mute/Unmute App** and a soft **pastel-red `Close Window`** row), a macOS-style **orange Mic Active privacy dot** whenever any app is capturing audio, live Wi-Fi & Bluetooth status indicators (**blue** when connected, **grey** when ON but disconnected, hidden when OFF), Clock/Calendar, far-right Show Desktop sliver, and an optional **Custom Quick Search** indexing both Start Menu shortcuts (clean 48×48 `SHIL_EXTRALARGE` icons with zero shortcut-arrow overlays) and all Windows 11 `shell:AppsFolder` Store/System apps |

## Controls

| Element | Single-Click | Double-Click | Right-Click |
| --- | --- | --- | --- |
| **Start button** | Native Windows Start Menu *(or optional built-in Quick Search with full `Win+<key>` chord support)* | Open centered **System Health & Optimizer** popup *(with confirmation, disclaimer & settings)* | Dock menu |
| **App icons** | Focus / minimize / open Window Picker (multi-window) | — | Open new / Pin / Unpin / Close; drag to reorder or auto-pin |
| **Floating Media Pill (Top / Left / Right)** | Hover to expand; **drag header** horizontally along Top or snap to Left/Right edge (Vertical Side Capsule); **click pill body** to jump to source app/tab; drag scrubber; `PiP` (Custom Document PiP with in-PiP CC/Quality/Speed), `⏮`/`⏭`, `⏯`, `1x` Speed drawer, `⚙` Settings drawer; `×` temporary dismiss without pausing | — | — *(toggled in Dock menu via **Floating Media Pill (Top)**)* |
| **Hidden Icons (`^`)** | Open hidden tray apps popup | — | Dock menu *(right-click icons inside popup for Open / Pin / Quit)* |
| **Quick Terminal (`>_`)** | Open PowerShell | Open PowerShell (Admin) | Choose Command Prompt or PowerShell (normal / Admin) |
| **AI Limit Monitor** | Open **AI Limit Monitor** *(first run lets you choose & link ChatGPT/Codex, Antigravity, Claude, and/or Grok; click any card header to shrink/pause, `↻` to refresh, or `⚙` to manage)* | — | Dock menu |
| **Screen Time Today** | Open Screen Time Today popup *(Top 6 active apps + Reset)* | — | Dock menu |
| **CPU / RAM** | Open Task Manager (Processes) | Open Task Manager on **Performance** tab | Dock menu |
| **Battery** | Open Battery & Power popup (Brightness, Energy Saver, Night Light, Power) | Toggle **Energy Saver** ON / OFF | Dock menu *(scroll inside popup adjusts brightness ±5%)* |
| **Volume / Wireless** | Open Quick Control Center *(slider & scroll adjust volume inside popup)* | Toggle **Mute / Unmute** | Dock menu |
| **Clock / Date** | Open **Custom Calendar & Focus** *(or native Windows `Win+N` when **Use Custom Calendar & Focus** is unchecked; scroll calendar to switch months; right-click DND/Bell inside popup for Notification Settings)* | — | Dock menu |
| **Top Pin Tab (Yellow / Green)** | Toggle **Auto-Hide** (Yellow) vs **Always Visible** (Green) *(can be hidden in Dock menu)* | — | Dock menu |
| **Far-Right Sliver** | Show Desktop (`Win+D`) | — | Dock menu |
| **Emergency Escape** | — | — | **`Ctrl + Alt + Shift + R`** switches Windows Taskbar to Visible immediately |

## Safety & native taskbar recovery

Lucent Rust is designed to be **100% non-destructive**:

- Never patches `explorer.exe`, injects DLLs into system processes, or deletes registry keys.
- Saves your original Windows AppBar state to `%APPDATA%\lucent-rust\taskbar_state.txt` before hiding the native taskbar so even a power cut or force-kill restores your exact prior state on the next run.
- Automatically restores the native taskbar on normal exit, Windows sign-out/shutdown (`WM_QUERYENDSESSION`), or panic hook.
- Sub-millisecond `SetWinEventHook` suppression prevents the native taskbar from flashing on focus changes or Explorer restarts while running.

### CLI flags

| Flag | Action |
| --- | --- |
| `--restore-taskbar` | Immediately restores the native Windows taskbar and exits |
| `--install-autostart` | Registers `LucentRustInstantStart` (standard privilege) |
| `--install-autostart-elevated` | Registers `LucentRustInstantStart` with highest privileges *(also see [`enable-elevated-dock.bat`](enable-elevated-dock.bat) for managing elevated apps like Task Manager)* |
| `--remove-autostart` | Removes the scheduled auto-start task |
| `--render-preview <path.bmp>` | Renders deterministic offline showcase previews without launching the dock |

## Privacy & network use

- **No telemetry, no analytics, no accounts, and no background network traffic.**
- Settings, pinned apps, optional calendar reminders, AI monitor provider choices, and daily screen time stats are stored locally as plain text under `%APPDATA%\lucent-rust\` (`pinned.txt`, `settings.txt`, `calendar_notes.txt`, `ai_monitor.txt`, `screentime.txt`).
- Network requests occur **only** when you manually click **Speed Test** (connecting to `speed.cloudflare.com`), open/refresh the **AI Limit Monitor** for the specific providers you explicitly enabled, or click **Check for Updates...** in the Dock Menu (zero background network polling).

## Build from source

Requirements: **Windows 11 (x64)** and the **Rust stable toolchain** (`rustup` / `cargo` with MSVC build tools).

```powershell
git clone https://github.com/ELith03/lucent-rust.git
cd lucent-rust
cargo build --release --locked
```

The standalone executable is written to `target\release\lucent-rust.exe` (optimized with `opt-level = "z"`, `lto = true`, `strip = true`).

## Project structure

| Source | Responsibility |
| --- | --- |
| [`src/main.rs`](src/main.rs) | Win32 window procs, layered surface blitting, auto-hide edge state machine, popup lifecycle, and event loop |
| [`src/render.rs`](src/render.rs) | Pure-Rust Liquid-Glass SDF renderer, cached glass panels, TrueType text painter, magnification math, and popup layouts |
| [`src/apps.rs`](src/apps.rs) | Window enumeration, multi-profile Chromium detection, UWP `AppsFolder` icon/launch support, bounded LRU icon cache, `.lnk` argument preservation, and lazy-resolved hidden tray apps |
| [`src/audio_mixer.rs`](src/audio_mixer.rs) | Pure-Rust COM WASAPI Audio Output Switcher (`IPolicyConfig`), Per-App Volume Mixer (`IAudioSessionManager2` + `ISimpleAudioVolume`), and default Microphone mute toggle |
| [`src/sysinfo.rs`](src/sysinfo.rs) | CPU/RAM/Battery telemetry, WASAPI master volume, `\\.\LCD` brightness, Energy Saver, Night Light, Keep Awake (`SetThreadExecutionState`), live Network Throughput (`GetIfTable`), Windows DWM accent color, real Windows 11 Do Not Disturb (`IQuietHoursSettings` COM), WinRT radios, WLAN API, Bluetooth KS audio IOCTLs, and PnP Bluetooth battery % |
| [`src/spring.rs`](src/spring.rs) | Clean-room damped harmonic spring physics solver for icon magnification, dock slide, GPU popup fade/glide, and OSD pills |
| [`src/osd.rs`](src/osd.rs) | Dynamic-Island-style floating OSD alert state machine (Volume, Brightness, Charging, Caps Lock, Num Lock, DND, Energy Saver, Night Light) |
| [`src/media.rs`](src/media.rs) | Pure-Rust WinRT SMTC Now Playing engine, cached-manager `Condvar` media watcher, auto-fit letterbox-trimming album art, interactive timeline seeking, and Prev / Play-Pause / Next transport controls (with ±10s fallback) |
| [`src/media_bridge.rs`](src/media_bridge.rs) | Pure-Rust localhost HTTP bridge (`127.0.0.1:47621`, 0% idle CPU) syncing Chrome/Edge/Brave media tabs, opening the official Chrome Web Store listing, and orchestrating reliable Custom Document PiP + focus restoration |
| [`src/lyrics.rs`](src/lyrics.rs) | Pure-Rust on-demand LRCLIB time-synced lyrics fetcher & LRC parser (`0` network calls when Off) |
| [`src/tools.rs`](src/tools.rs) | Pure-Rust inline Calculator, Unit Converter, and on-demand Live Screen Color Picker (Eyedropper with 11×11 magnifier loupe) |
| [`browser-bridge/`](browser-bridge) | Open-source Manifest V3 [**Lucent Media Bridge**](https://chromewebstore.google.com/detail/fnpnegkckcfhlimcnppdppodkoolmmgc) extension (*live on Chrome Web Store*, `0` browser permissions) powering Custom Document PiP (WebGL2 mipmap+CAS HD sharpness, auto-fit vertical `[CC]`, dynamic Quality + `Auto`, `0.5x–5.0x` Speed, vivid center hover controls) |
| [`src/aimonitor.rs`](src/aimonitor.rs) | Pure-Rust on-demand AI Limit Monitor (shared WinHTTP session + surrogate-safe JSON parser) dynamically tracking ChatGPT/Codex, Antigravity, Claude, and Grok/xAI quotas |
| [`src/screentime.rs`](src/screentime.rs) | AFK-aware active desktop app Screen Time tracker with foreground caching and automatic daily rollover |
| [`src/calendar.rs`](src/calendar.rs) | Pure-Rust civil calendar math, relative day countdowns, unlimited timed & checkable reminders with midnight-safe alarm scheduling & snooze, and custom-time Focus timer |
| [`src/speedtest.rs`](src/speedtest.rs) | On-demand pure-Rust WinHTTP speed test engine (shared session, HTTP 2xx validation, idle latency, parallel download + loaded latency, adaptive upload) |
| [`src/ole_drop.rs`](src/ole_drop.rs) | Pure-Rust COM `IDropTarget` (`ole32.dll`) powering spring-loaded drag-hover app & multi-window switching plus `CF_HDROP` drag-to-pin |
| [`src/optimizer.rs`](src/optimizer.rs) | Standard-user (zero-UAC) System Health & Optimizer engine (`NtQuerySystemInformation(5)`, PowrProf Power Mode overlay, WASAPI audio/UWP foreground tree protection, state-preserving EcoQoS + auto-restore, selective idle RAM trim with 60s cooldown, opt-in `>24h %TEMP%` cleanup) |
| [`src/updater.rs`](src/updater.rs) | On-demand GitHub Releases self-updater over WinHTTP with native Windows CNG (`bcrypt.dll`) SHA-256 verification and atomic executable swap |
| [`src/taskbar.rs`](src/taskbar.rs) | Non-destructive native taskbar hiding, on-demand WinEvent suppression thread, and crash-safe state restoration |
| [`src/winkey.rs`](src/winkey.rs) | Optional low-level keyboard hook for custom Start launcher (with atomic `Win+<key>` chord replay), OSD hotkeys, and global `Ctrl+Alt+Shift+R` emergency restore |
| [`src/autostart.rs`](src/autostart.rs) | Zero-delay Windows Task Scheduler registration (`LucentRustInstantStart`) with cached status lookup |

## License

[MIT](LICENSE) · Copyright © 2026 EL
