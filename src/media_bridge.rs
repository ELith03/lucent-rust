//! Ultra-lightweight pure-Rust localhost bridge (`127.0.0.1:47621`) connecting Chrome/Edge/Brave
//! video/audio tabs to Lucent Rust's Floating Media Pill for exact tab jumping, 0.5x–5.0x speed
//! control, YouTube quality switching, live [CC] subtitle detection/toggle, and Auto Picture-in-Picture.
//!
//! Uses only `std::net::TcpListener` (0 extra crates, 0% CPU and ~0 KB RAM while idle).

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, SW_SHOWNORMAL};

pub const BRIDGE_PORT: u16 = 47621;

const EXT_MANIFEST: &str = include_str!("../browser-bridge/manifest.json");
const EXT_PAGE_HOOK: &str = include_str!("../browser-bridge/page_hook.js");
const EXT_CONTENT: &str = include_str!("../browser-bridge/content.js");
const EXT_BACKGROUND: &str = include_str!("../browser-bridge/background.js");
const EXT_POPUP_HTML: &str = include_str!("../browser-bridge/popup.html");
const EXT_POPUP_JS: &str = include_str!("../browser-bridge/popup.js");
const EXT_ICON_16: &[u8] = include_bytes!("../browser-bridge/icons/icon16.png");
const EXT_ICON_48: &[u8] = include_bytes!("../browser-bridge/icons/icon48.png");
const EXT_ICON_128: &[u8] = include_bytes!("../browser-bridge/icons/icon128.png");

/// Live browser media telemetry pushed by the optional Lucent Media Bridge extension.
#[derive(Clone, Debug)]
pub struct BridgeState {
    pub connected: bool,
    pub last_seen: Option<Instant>,
    pub is_video: bool,
    pub playing: bool,
    pub title: String,
    pub playback_rate: f32,
    pub cc_available: bool,
    pub cc_on: bool,
    pub cc_text: String,
    pub quality: String,
    pub qualities: Vec<String>,
    pub pip_active: bool,
}

impl Default for BridgeState {
    fn default() -> Self {
        Self {
            connected: false,
            last_seen: None,
            is_video: false,
            playing: false,
            title: String::new(),
            playback_rate: 1.0,
            cc_available: false,
            cc_on: false,
            cc_text: String::new(),
            quality: String::new(),
            qualities: Vec::new(),
            pip_active: false,
        }
    }
}

impl BridgeState {
    /// Returns `true` if the extension checked in recently (< 4.5s ago).
    pub fn is_fresh(&self) -> bool {
        self.connected
            && self
                .last_seen
                .map(|t| t.elapsed() < Duration::from_millis(4500))
                .unwrap_or(false)
    }
}

#[derive(Clone, Debug)]
pub enum BridgeCmd {
    FocusTab,
    SetRate(f32),
    SetQuality(String),
    ToggleCc,
    TogglePip,
    EnterPip,
    SetAutoPip(bool),
}

impl BridgeCmd {
    fn to_json(&self) -> String {
        match self {
            BridgeCmd::FocusTab => "{\"cmd\":\"focus_tab\"}".to_string(),
            BridgeCmd::SetRate(r) => format!("{{\"cmd\":\"set_rate\",\"value\":{:.2}}}", r),
            BridgeCmd::SetQuality(q) => {
                let clean: String = q
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                    .collect();
                format!("{{\"cmd\":\"set_quality\",\"value\":\"{clean}\"}}")
            }
            BridgeCmd::ToggleCc => "{\"cmd\":\"toggle_cc\"}".to_string(),
            BridgeCmd::TogglePip => "{\"cmd\":\"toggle_pip\"}".to_string(),
            BridgeCmd::EnterPip => "{\"cmd\":\"enter_pip\"}".to_string(),
            BridgeCmd::SetAutoPip(on) => {
                format!("{{\"cmd\":\"set_auto_pip\",\"value\":{}}}", if *on { "true" } else { "false" })
            }
        }
    }
}

/// Converts YouTube internal quality tokens into crisp display badges (`"hd1080"` -> `"1080p"`).
pub fn quality_display_label(raw: &str) -> &'static str {
    match raw {
        "highres" => "8K",
        "hd2160" => "4K",
        "hd1440" => "1440p",
        "hd1080" => "1080p",
        "hd720" => "720p",
        "large" => "480p",
        "medium" => "360p",
        "small" => "240p",
        "tiny" => "144p",
        "auto" | "" => "Auto",
        _ => "Auto",
    }
}

struct BridgeShared {
    state: BridgeState,
    cmds: VecDeque<BridgeCmd>,
}

static SHARED: OnceLock<Mutex<BridgeShared>> = OnceLock::new();
static RUNNING: AtomicBool = AtomicBool::new(false);

fn shared() -> &'static Mutex<BridgeShared> {
    SHARED.get_or_init(|| {
        Mutex::new(BridgeShared {
            state: BridgeState::default(),
            cmds: VecDeque::new(),
        })
    })
}

pub fn queue_command(cmd: BridgeCmd) {
    if let Ok(mut g) = shared().lock() {
        // Coalesce duplicate SetRate commands so dragging the speed slider stays instant
        if matches!(cmd, BridgeCmd::SetRate(_)) {
            g.cmds.retain(|c| !matches!(c, BridgeCmd::SetRate(_)));
        }
        if g.cmds.len() >= 12 {
            g.cmds.pop_front();
        }
        g.cmds.push_back(cmd);
    }
}

pub fn snapshot() -> BridgeState {
    shared()
        .lock()
        .map(|g| {
            let mut s = g.state.clone();
            if !s.is_fresh() {
                s.connected = false;
            }
            s
        })
        .unwrap_or_default()
}

pub fn stop_bridge_server() {
    RUNNING.store(false, Ordering::Release);
    // Poke the loopback listener once so `accept()` unblocks immediately on clean exit
    let _ = TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], BRIDGE_PORT)),
        Duration::from_millis(80),
    );
}

pub fn start_bridge_server(notify_hwnd: HWND, msg: u32) {
    if RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    let hwnd_raw = notify_hwnd as isize;
    let _ = std::thread::Builder::new()
        .name("lucent-media-bridge".into())
        .spawn(move || {
            let Ok(listener) = TcpListener::bind(("127.0.0.1", BRIDGE_PORT)) else {
                RUNNING.store(false, Ordering::Release);
                return;
            };
            for incoming in listener.incoming() {
                if !RUNNING.load(Ordering::Acquire) {
                    break;
                }
                if let Ok(mut stream) = incoming {
                    handle_client(&mut stream, hwnd_raw, msg);
                }
            }
        });
}

fn handle_client(stream: &mut TcpStream, hwnd_raw: isize, msg: u32) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(400)));

    let mut buf = [0u8; 8192];
    let n = match stream.read(&mut buf) {
        Ok(n) if n > 0 => n,
        _ => return,
    };
    let req = String::from_utf8_lossy(&buf[..n]);

    // Handle CORS preflight cleanly for Chrome/Edge extension requests
    if req.starts_with("OPTIONS ") {
        let resp = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nConnection: close\r\n\r\n";
        let _ = stream.write_all(resp.as_bytes());
        return;
    }

    let body = req
        .split_once("\r\n\r\n")
        .or_else(|| req.split_once("\n\n"))
        .map(|(_, b)| b)
        .unwrap_or("");

    let mut changed = false;
    let mut pending_json = String::from("{\"commands\":[");

    if let Ok(mut g) = shared().lock() {
        if !body.trim().is_empty() {
            let prev = g.state.clone();
            let mut next = BridgeState {
                connected: true,
                last_seen: Some(Instant::now()),
                is_video: json_bool(body, "isVideo").unwrap_or(prev.is_video),
                playing: json_bool(body, "playing").unwrap_or(prev.playing),
                title: json_str(body, "title").unwrap_or(prev.title.clone()),
                playback_rate: json_f32(body, "playbackRate")
                    .unwrap_or(prev.playback_rate)
                    .clamp(0.25, 5.0),
                cc_available: json_bool(body, "ccAvailable").unwrap_or(false),
                cc_on: json_bool(body, "ccOn").unwrap_or(false),
                cc_text: json_str(body, "ccText").unwrap_or_default(),
                quality: json_str(body, "quality").unwrap_or_default(),
                qualities: json_str_array(body, "qualities"),
                pip_active: json_bool(body, "pipActive").unwrap_or(false),
            };
            if next.qualities.is_empty() && !next.quality.is_empty() {
                next.qualities.push(next.quality.clone());
            }
            changed = !prev.connected
                || prev.is_video != next.is_video
                || prev.playing != next.playing
                || (prev.playback_rate - next.playback_rate).abs() > 0.01
                || prev.cc_available != next.cc_available
                || prev.cc_on != next.cc_on
                || prev.cc_text != next.cc_text
                || prev.quality != next.quality
                || prev.pip_active != next.pip_active;
            g.state = next;
        }
        let mut first = true;
        while let Some(c) = g.cmds.pop_front() {
            if !first {
                pending_json.push(',');
            }
            first = false;
            pending_json.push_str(&c.to_json());
        }
    }
    pending_json.push_str("]}");

    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        pending_json.len(),
        pending_json
    );
    let _ = stream.write_all(resp.as_bytes());

    if changed && hwnd_raw != 0 {
        unsafe {
            PostMessageW(hwnd_raw as HWND, msg, 0, 0);
        }
    }
}

/// Extracts the bundled 4-file Manifest V3 extension into `%APPDATA%\lucent-rust\browser-bridge\`
/// and opens the folder in Explorer so the user can load it in Chrome/Edge in 1 click.
pub fn extract_and_open_extension_folder() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    let dir = PathBuf::from(base).join("lucent-rust").join("browser-bridge");
    let _ = std::fs::create_dir_all(dir.join("icons"));
    let _ = std::fs::write(dir.join("manifest.json"), EXT_MANIFEST);
    let _ = std::fs::write(dir.join("page_hook.js"), EXT_PAGE_HOOK);
    let _ = std::fs::write(dir.join("content.js"), EXT_CONTENT);
    let _ = std::fs::write(dir.join("background.js"), EXT_BACKGROUND);
    let _ = std::fs::write(dir.join("popup.html"), EXT_POPUP_HTML);
    let _ = std::fs::write(dir.join("popup.js"), EXT_POPUP_JS);
    let _ = std::fs::write(dir.join("icons").join("icon16.png"), EXT_ICON_16);
    let _ = std::fs::write(dir.join("icons").join("icon48.png"), EXT_ICON_48);
    let _ = std::fs::write(dir.join("icons").join("icon128.png"), EXT_ICON_128);
    let readme = "Lucent Media Bridge (Chrome / Edge / Brave)\r\n\
        1. Open chrome://extensions (or edge://extensions)\r\n\
        2. Enable 'Developer mode' (top-right)\r\n\
        3. Click 'Load unpacked' and pick this folder!\r\n\
        4. Refresh any open YouTube/video tab once.\r\n";
    let _ = std::fs::write(dir.join("HOW_TO_INSTALL.txt"), readme);

    let path_str = dir.to_string_lossy().to_string();
    let op: Vec<u16> = "open\0".encode_utf16().collect();
    let target: Vec<u16> = path_str.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
    }
    Some(dir)
}

fn find_json_val_start(json: &str, key: &str) -> Option<usize> {
    let needle = format!("\"{key}\"");
    let pos = json.find(&needle)?;
    let bytes = json.as_bytes();
    let mut i = pos + needle.len();
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b':' {
        return None;
    }
    i += 1;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    Some(i)
}

fn json_bool(json: &str, key: &str) -> Option<bool> {
    let i = find_json_val_start(json, key)?;
    let rest = &json[i..];
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

fn json_f32(json: &str, key: &str) -> Option<f32> {
    let i = find_json_val_start(json, key)?;
    let rest = &json[i..];
    let end = rest
        .find(|c: char| !c.is_ascii_digit() && c != '.' && c != '-')
        .unwrap_or(rest.len());
    rest[..end].parse::<f32>().ok()
}

fn json_str(json: &str, key: &str) -> Option<String> {
    let i = find_json_val_start(json, key)?;
    let bytes = json.as_bytes();
    if i >= bytes.len() || bytes[i] != b'"' {
        return None;
    }
    let mut out = String::new();
    let chars: Vec<char> = json[i + 1..].chars().collect();
    let mut ci = 0usize;
    while ci < chars.len() {
        match chars[ci] {
            '"' => return Some(out),
            '\\' if ci + 1 < chars.len() => {
                ci += 1;
                match chars[ci] {
                    'n' => out.push(' '),
                    'r' => {}
                    't' => out.push(' '),
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    other => out.push(other),
                }
            }
            c => out.push(c),
        }
        ci += 1;
    }
    None
}

fn json_str_array(json: &str, key: &str) -> Vec<String> {
    let Some(i) = find_json_val_start(json, key) else {
        return Vec::new();
    };
    let rest = &json[i..];
    if !rest.starts_with('[') {
        return Vec::new();
    }
    let Some(end) = rest.find(']') else {
        return Vec::new();
    };
    let inner = &rest[1..end];
    let mut out = Vec::new();
    let mut cur = inner;
    while let Some(a) = cur.find('"') {
        let after = &cur[a + 1..];
        let Some(b) = after.find('"') else { break };
        out.push(after[..b].to_string());
        cur = &after[b + 1..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bridge_json_and_quality_labels() {
        let sample = r#"{"isVideo":true,"playing":true,"title":"Test","playbackRate":2.5,"ccAvailable":true,"ccOn":true,"ccText":"Hello world","quality":"hd1080","qualities":["hd2160","hd1080","hd720","auto"],"pipActive":false}"#;
        assert_eq!(json_bool(sample, "isVideo"), Some(true));
        assert_eq!(json_f32(sample, "playbackRate"), Some(2.5));
        assert_eq!(json_str(sample, "ccText").as_deref(), Some("Hello world"));
        assert_eq!(json_str(sample, "quality").as_deref(), Some("hd1080"));
        assert_eq!(
            json_str_array(sample, "qualities"),
            vec!["hd2160", "hd1080", "hd720", "auto"]
        );
        assert_eq!(quality_display_label("hd2160"), "4K");
        assert_eq!(quality_display_label("hd1080"), "1080p");
    }
}
