# Lucent Rust

An ultra-lightweight, pure-Rust **Liquid Glass** floating dock and Quick Control Center for Windows 11.

Built directly on Win32, DWM, WASAPI, WinRT, and WinHTTP — with **no Electron, no WebView2, no browser engine, and a single crate (`windows-sys`)**. Runs in **~3 MB Private Working Set RAM**, **0% idle CPU**, and ships as a single **~750 KB** portable `.exe`.

[![Build Windows Release](https://github.com/ELith03/lucent-rust/actions/workflows/build.yml/badge.svg)](https://github.com/ELith03/lucent-rust/actions/workflows/build.yml)
[![Latest Release](https://img.shields.io/github/v/release/ELith03/lucent-rust?color=0A84FF)](https://github.com/ELith03/lucent-rust/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-3D4456.svg)](LICENSE)

>**Disclaimer:**
> - **RAM usage.** Lucent Rust keeps the built-in Windows taskbar (`explorer.exe`) loaded in memory while it’s hidden so it can be restored immediately. The dock adds about **3 MB** of RAM usage, compared with the **150–300 MB** typical of Electron or WebView2 docks.
> - **Restore the taskbar and reopen the dock.** Press `Ctrl + Alt + Shift + R` to restore the Windows taskbar, or right-click the dock’s Start button and select **Exit Lucent Rust**. To reopen the dock, double-click `lucent-rust.exe` or search for **Lucent Rust** in the Start menu if you have a shortcut.
> - **Auto-start at sign-in.** Auto-start is off by default. To enable it, right-click the dock’s Start button and select **Instant Auto-Start on Login**. A checkmark confirms it’s enabled. Select it again to turn it off.

## Download

### [Download `lucent-rust.exe` — Latest Release](https://github.com/ELith03/lucent-rust/releases/latest)

**Windows 11 (64-bit) · Single portable binary (~750 KB) · ~3 MB RAM · Zero installer required**

[All releases & SHA-256 checksums](https://github.com/ELith03/lucent-rust/releases)

Download `lucent-rust.exe`, place it in any folder you want to keep, and double-click to run. It immediately replaces the native taskbar non-destructively and restores it cleanly on exit, sign-out, or `Ctrl + Alt + Shift + R`.

<p align="center">
  <img src="docs/previews/showcase.png" alt="Lucent Rust floating Liquid-Glass dock with Quick Control Center, inline Wi-Fi picker, and built-in Internet Speed Test" width="880">
</p>

## Why build this in pure Rust?

Most modern Windows docks wrap Chromium or WebView2, quietly consuming 150–400 MB of RAM just to draw a row of icons. **Lucent Rust** takes inspiration from the Liquid Glass aesthetic of [Lucent](https://github.com/Ayoub-Yone/Lucent) and implements the entire renderer, compositor, audio/power/wireless controls, and speed test natively in Rust:

| Metric | Lucent Rust |
| --- | --- |
| Private Working Set RAM | **~3.0 – 4.8 MB** *(auto-frees popup surfaces & blur cache on close)* |
| Idle CPU usage | **0.0%** (event-driven WinEvent hooks + cached glass surfaces) |
| Binary size | **~750 KB** standalone `.exe` |
| External runtime | **None** (uses built-in Windows APIs only) |
| Crate dependencies | **1** (`windows-sys`) |

## Get started

1. **Run:** launch `lucent-rust.exe`. Your native Windows taskbar is hidden automatically without modifying system files.
2. **Pin & arrange apps:** drag `.exe` / `.lnk` shortcuts onto the dock to pin them, or click-and-hold (or touchpad double-tap-and-hold) any dock icon to reorder it.
3. **Pin or auto-hide the dock:** click the small **Yellow / Green pin tab** protruding above the divider between the Clock and Show Desktop — **Yellow** = Auto-Hide (reveals only when your cursor hits the bottommost pixel of the screen), **Green** = Always Visible — or right-click the dock → **Pin Dock (Always Visible)** (you can also hide the top pin tab via **Show Top Pin Tab**).
4. **Instant auto-start (optional):** right-click the dock → **Instant Auto-Start on Login** to register a zero-delay Windows Scheduled Task (`LucentRustInstantStart`) so the dock appears before the native taskbar can flash on boot.
5. **Show or restore the Windows taskbar:** press **`Ctrl + Alt + Shift + R`** at any time, right-click the dock → **Windows Taskbar: Visible (Ctrl+Alt+Shift+R)**, or run `lucent-rust.exe --restore-taskbar`.

<p align="center">
  <img src="docs/previews/power-and-bluetooth.png" alt="Lucent Rust Battery and Power popup with brightness slider, Energy Saver, Night Light, expanded Quick Controls drawer, and Bluetooth audio controls" width="880">
</p>

<p align="center">
  <img src="docs/previews/calendar-and-focus.png" alt="Lucent Rust Custom Calendar and Focus Session popup with Do Not Disturb toggle, quick per-date notes, Pomodoro timer, and inline Clock and Date Format customizer" width="880">
</p>

## What it does

| Feature | Details |
| --- | --- |
| **Liquid-Glass Floating Dock** | Soft dark acrylic pill with 135° prismatic specular rim, 60 FPS Mexican-hat hover magnification, native Per-Monitor HiDPI scaling (100%–200%+ displays) + right-click **Dock Size** (`85%`–`130%`), strict 1-pixel bottom-edge auto-hide, and automatic hide during fullscreen apps/games |
| **Multi-Profile Chrome / Edge / Brave** | Detects per-profile `AppUserModelID` and live window `HICON` so separate signed-in browser profiles appear as distinct icons with their real profile picture badges |
| **Native UWP & Store App Support** | Resolves `shell:AppsFolder\<AUMID>` for Windows 11 apps (Settings, Calculator, Photos, Store, etc.) for crisp 48×48 icons, pinning, and relaunching |
| **Multi-Window Picker & Live GPU Previews** | Hovering or clicking grouped apps (e.g., multiple RDP, Explorer, or Chrome windows) opens a stable window list with live DWM GPU thumbnails; single-window apps also show an interactive live preview card with a top-right `×` close button |
| **Inline Quick Control Center** | Split Wi-Fi and Bluetooth tiles (left toggles radio via WinRT, right `>` opens inline pickers), expandable `More` drawer (Airplane, Accessibility, Live captions, Hotspot, Nearby share, Cast, Project), interactive WASAPI volume slider, Volume Mixer shortcut, and Settings gear |
| **Inline Wi-Fi Manager** | Live scan & refresh, signal strength bars, one-click connect/disconnect, inline password prompt with `Ctrl+V` paste for unsaved secured networks, and right-click context menu (`Connect` / `Disconnect`, `Properties`, `Forget`) |
| **Native Bluetooth Audio Connect / Disconnect** | One-click connect & disconnect for paired Bluetooth audio devices via direct Kernel Streaming `IOCTL_KS_PROPERTY` (`KSPROPSETID_BTAUDIO`) + `IOCTL_BTH_DISCONNECT_DEVICE` — never disables audio drivers |
| **Built-in Internet Speed Test** | Pure-Rust WinHTTP speed test accessible from the Quick Control Center footer and the Wi-Fi sub-page header — shows a live hero readout plus **Download (`Mbps`)**, **Upload (`Mbps`)**, **Idle Latency (`ms`)**, and **Loaded Latency (`ms`)** |
| **Custom Calendar, Notes & Focus Session** | Interactive Liquid-Glass calendar (mouse-wheel month switching, `Today` jump, exact day countdowns like `"In 11 days"`, and local per-date quick notes), native Windows 11 **Do Not Disturb** toggle, quick `Win+N` Notifications button, built-in **Focus / Pomodoro timer** (`15m`/`25m`/`45m`/`60m`, optional Auto-DND, live dock countdown), and an inline **Clock & Date Format** customizer (`12h`/`24h`, seconds, weekday, year, 5 date styles) — toggleable in Dock Menu via **Use Custom Calendar & Focus** |
| **Battery, Brightness & Power Popup** | Live battery charge meter & ETA, hardware `\\.\LCD` brightness slider (drag or scroll), native **Energy Saver** (PowrProf) and **Night Light** (CloudStore) toggles, plus 5 power actions (Sleep, Lock, Hibernate, double-click-confirm Restart & Shut down) |
| **Stacked `^` Hidden Tray & `>_` Quick Terminal** | Top half opens hidden background tray apps; bottom half launches PowerShell (single-click), PowerShell as Admin (double-click), or a right-click picker for Command Prompt & PowerShell (normal / Admin) |
| **Live System Telemetry** | Zero-allocation 1 Hz CPU %, RAM %, Battery % (with charging bolt & Energy Saver leaf badges), WASAPI Volume % / Mute, live Wi-Fi & Bluetooth status indicators, Clock/Calendar, and far-right Show Desktop sliver |

## Controls

| Element | Single-Click | Double-Click | Right-Click |
| --- | --- | --- | --- |
| **Start button** | Native Windows Start Menu *(or optional built-in Quick Search)* | — | Dock menu |
| **App icons** | Focus / minimize / open Window Picker (multi-window) | — | Open new / Pin / Unpin / Close; drag to reorder or auto-pin |
| **Hidden Icons (`^`)** | Open hidden tray apps popup | — | Dock menu *(right-click icons inside popup for Open / Pin / Quit)* |
| **Quick Terminal (`>_`)** | Open PowerShell | Open PowerShell (Admin) | Choose Command Prompt or PowerShell (normal / Admin) |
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
- Settings, pinned apps, and optional calendar notes are stored locally as plain text under `%APPDATA%\lucent-rust\` (`pinned.txt`, `settings.txt`, `calendar_notes.txt`).
- Network requests occur **only** when you manually click the **Speed Test** speedometer icon (or **Re-test**), connecting directly to Cloudflare's public speed test endpoints (`speed.cloudflare.com/__down` and `/__up`) via Windows' built-in `winhttp.dll`. Cancelling or closing the popup immediately aborts all requests.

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
| [`src/apps.rs`](src/apps.rs) | Window enumeration, multi-profile Chromium detection, UWP `AppsFolder` icon/launch support, drag-drop shortcuts, and hidden tray apps |
| [`src/sysinfo.rs`](src/sysinfo.rs) | CPU/RAM/Battery telemetry, WASAPI master volume, `\\.\LCD` brightness, Energy Saver, Night Light, Windows 11 Do Not Disturb (WNF), WinRT radios, WLAN API, and Bluetooth KS audio IOCTLs |
| [`src/calendar.rs`](src/calendar.rs) | Pure-Rust civil calendar math, relative day countdowns, local per-date quick notes storage, and Pomodoro Focus Session timer |
| [`src/speedtest.rs`](src/speedtest.rs) | On-demand pure-Rust WinHTTP speed test engine (idle latency, parallel download + loaded latency, adaptive upload) |
| [`src/taskbar.rs`](src/taskbar.rs) | Non-destructive native taskbar hiding, WinEvent suppression thread, and crash-safe state restoration |
| [`src/winkey.rs`](src/winkey.rs) | Optional low-level keyboard hook for custom Start launcher + global `Ctrl+Alt+Shift+R` emergency restore |
| [`src/autostart.rs`](src/autostart.rs) | Zero-delay Windows Task Scheduler registration (`LucentRustInstantStart`) |

## License

[MIT](LICENSE) · Copyright © 2026 EL
