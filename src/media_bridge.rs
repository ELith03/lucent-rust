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
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    MAPVK_VK_TO_VSC, VK_F20,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, IsIconic, IsWindow, PostMessageW, SetForegroundWindow, ShowWindowAsync,
    SW_MINIMIZE, SW_SHOWNORMAL,
};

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
    pub quality_label: String,
    pub qualities: Vec<String>,
    pub quality_labels: Vec<String>,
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
            quality_label: String::new(),
            qualities: Vec::new(),
            quality_labels: Vec::new(),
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
    ExitPip,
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
            BridgeCmd::ExitPip => "{\"cmd\":\"exit_pip\"}".to_string(),
            BridgeCmd::SetAutoPip(on) => {
                format!("{{\"cmd\":\"set_auto_pip\",\"value\":{}}}", if *on { "true" } else { "false" })
            }
        }
    }
}

static PIP_OP_ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn is_pip_op_active() -> bool {
    PIP_OP_ACTIVE.load(Ordering::Acquire)
}

unsafe fn send_f20() {
    let scan = MapVirtualKeyW(VK_F20 as u32, MAPVK_VK_TO_VSC) as u16;
    let key_ev = |up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_F20,
                wScan: scan,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [key_ev(false), key_ev(true)];
    SendInput(
        inputs.len() as u32,
        inputs.as_ptr(),
        std::mem::size_of::<INPUT>() as i32,
    );
}

/// Reliably enters real Chrome/Edge HTML5 Picture-in-Picture even when the browser is minimized
/// or on a different tab:
/// 1. Briefly focuses the playing browser window + switches to the exact playing tab (`FocusTab`).
/// 2. Injects a genuine OS `F20` keystroke (`VK_F20 = 0x83`, zero Chrome/Windows/website bindings)
///    directly into the page's synchronous trusted `keydown` handler in `page_hook.js` (grants real
///    Blink `isTrusted` user activation without colliding with Chrome's `Alt+Shift+P` tab groups!).
/// 3. Immediately restores the user's previous foreground window (and re-minimizes the browser if
///    it was minimized) while the floating PiP video stays on top!
pub fn trigger_pip_enter_reliable(source_app: String, media_title: String) {
    if PIP_OP_ACTIVE.swap(true, Ordering::AcqRel) {
        return;
    }
    let prev_fg_raw = unsafe { GetForegroundWindow() as isize };
    let target_raw = crate::apps::find_media_source_window(&source_app, &media_title)
        .map(|h| h as isize)
        .unwrap_or(0);
    if target_raw == 0 {
        PIP_OP_ACTIVE.store(false, Ordering::Release);
        return;
    }

    let _ = std::thread::Builder::new()
        .name("lucent-pip-trigger".into())
        .spawn(move || {
            let target = target_raw as HWND;
            let prev_fg = prev_fg_raw as HWND;
            let was_iconic = unsafe { IsIconic(target) != 0 };
            let was_same_fg = prev_fg == target;
            let needle: String = media_title
                .trim()
                .to_ascii_lowercase()
                .chars()
                .take(12)
                .collect();

            // 1. Activate the exact playing tab & bring browser forward
            queue_command(BridgeCmd::FocusTab);
            crate::apps::focus_hwnd_preserve_state(target);

            // 2. Wait cleanly until target window is foreground AND showing the playing tab title
            //    (exits in ~45ms if already on that tab; allows up to 1650ms for throttled background tabs)
            let wait_start = Instant::now();
            let mut ready = false;
            while wait_start.elapsed() < Duration::from_millis(1650) {
                let is_fg = unsafe { GetForegroundWindow() == target };
                let title_ok = if needle.is_empty() {
                    true
                } else {
                    crate::apps::get_window_title(target)
                        .to_ascii_lowercase()
                        .contains(&needle)
                };
                if is_fg && title_ok {
                    std::thread::sleep(Duration::from_millis(55));
                    ready = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }

            // 3. Only send F20 if the playing video tab is confirmed foreground (never misfire!)
            if ready {
                unsafe {
                    send_f20();
                }

                // 4. Wait briefly for Chrome to pop out PiP; retry F20 once at 240ms if page focus just settled
                let pip_wait = Instant::now();
                let mut retried = false;
                while pip_wait.elapsed() < Duration::from_millis(480) {
                    if snapshot().pip_active {
                        break;
                    }
                    if !retried && pip_wait.elapsed() >= Duration::from_millis(230) {
                        retried = true;
                        if unsafe { GetForegroundWindow() == target } {
                            unsafe {
                                send_f20();
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(30));
                }
            }

            // 5. Restore browser minimized state & previous active window cleanly
            unsafe {
                if was_iconic && IsWindow(target) != 0 {
                    ShowWindowAsync(target, SW_MINIMIZE);
                    std::thread::sleep(Duration::from_millis(35));
                }
                if !was_same_fg && !prev_fg.is_null() && IsWindow(prev_fg) != 0 {
                    SetForegroundWindow(prev_fg);
                }
            }
            // Brief settle grace so sync_media_pill_visibility doesn't re-trigger Auto-PiP on restore
            std::thread::sleep(Duration::from_millis(350));
            PIP_OP_ACTIVE.store(false, Ordering::Release);
        });
}

/// Converts YouTube internal quality tokens into crisp display labels (`"hd1080"` -> `"1080p"`).
pub fn quality_display_label(raw: &str) -> &'static str {
    match raw {
        "highres" => "4320p",
        "hd2160" => "2160p",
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

/// Formats YouTube's exact label (`"1080p60 HD"` / `"2160p60"` / `"1080p"` / `"480p"`) into a clean
/// `(optional_top_micro_tag, main_badge)` pair for the Media Pill's dynamic Quality button:
/// - `4320p` (`8K`) -> `(Some("4320p/60" or "4320p"), "8K")`
/// - `2160p` (`4K`) -> `(Some("2160p/60" or "2160p"), "4K")`
/// - `1440p` (`2K`) -> `(Some("1440p/60" or "1440p"), "2K")`
/// - `1080p` / `720p` -> `(Some("1080p/60" or "1080p" / "720p/60" or "720p"), "HD")`
/// - `480p` / `360p` / `240p` / `144p` -> `(None, "480p" / "360p" / "240p" / "144p")` (never "HD"!)
/// - `Auto` / unknown -> `(None, "Auto")`
pub fn quality_button_parts(raw_tok: &str, exact_label: &str) -> (Option<String>, String) {
    let trimmed = exact_label.trim();
    // Extract numeric resolution height (e.g. "2160") and optional high-fps suffix (e.g. "60"/"50")
    // strictly from the video's real YouTube label so we ONLY show `/60` when the video actually has it!
    let (res_num, fps_opt) = parse_res_and_fps(trimmed).unwrap_or_else(|| {
        let fallback_h = match raw_tok {
            "highres" => 4320,
            "hd2160" => 2160,
            "hd1440" => 1440,
            "hd1080" => 1080,
            "hd720" => 720,
            "large" => 480,
            "medium" => 360,
            "small" => 240,
            "tiny" => 144,
            _ => 0,
        };
        (fallback_h, None)
    });

    if res_num == 0 {
        return (None, "Auto".to_string());
    }
    let top_str = match fps_opt {
        Some(fps) => format!("{res_num}p/{fps}"),
        None => format!("{res_num}p"),
    };
    if res_num >= 4320 {
        (Some(top_str), "8K".to_string())
    } else if res_num >= 2160 {
        (Some(top_str), "4K".to_string())
    } else if res_num >= 1440 {
        (Some(top_str), "2K".to_string())
    } else if res_num >= 720 {
        (Some(top_str), "HD".to_string())
    } else {
        // 480p, 360p, 240p, 144p -> clean direct label, NO "HD"!
        (None, top_str)
    }
}

/// Formats a single option pill label cleanly (`"1080p60"` -> `"1080p/60"`, `"480p"` -> `"480p"`).
pub fn quality_option_display(raw_tok: &str, exact_label: Option<&str>) -> String {
    if let Some(lbl) = exact_label {
        if let Some((res, fps)) = parse_res_and_fps(lbl) {
            return match fps {
                Some(f) => format!("{res}p/{f}"),
                None => format!("{res}p"),
            };
        }
        let clean = lbl.trim();
        if !clean.is_empty() && clean != raw_tok {
            return clean.to_string();
        }
    }
    quality_display_label(raw_tok).to_string()
}

fn parse_res_and_fps(label: &str) -> Option<(u32, Option<u32>)> {
    let low = label.trim().to_ascii_lowercase();
    let p_idx = low.find('p')?;
    let digits_before: String = low[..p_idx]
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    let res: u32 = digits_before.parse().ok()?;
    if !(144..=8640).contains(&res) {
        return None;
    }
    let after = low[p_idx + 1..].trim_start_matches('/').trim_start();
    let fps_digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    let fps = fps_digits
        .parse::<u32>()
        .ok()
        .filter(|&f| (24..=240).contains(&f));
    Some((res, fps))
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

/// Authoritative live freshness check against the shared bridge server state.
/// Never goes stale even when steady-state heartbeats suppress UI redraw messages!
pub fn is_connected_fresh() -> bool {
    shared()
        .lock()
        .map(|g| g.state.is_fresh())
        .unwrap_or(false)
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

/// Reads a complete HTTP/1.1 request (headers + full `Content-Length` body) even when Chrome
/// splits headers and JSON body across separate TCP packets. Prevents premature close / TCP RST!
fn read_full_http_request(stream: &mut TcpStream) -> Option<(String, String)> {
    let mut raw = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    let mut header_end: Option<(usize, usize)> = None; // (body_start, content_length)
    let max_total = 32 * 1024;

    loop {
        let n = match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        raw.extend_from_slice(&chunk[..n]);
        if raw.len() > max_total {
            break;
        }
        if header_end.is_none() {
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                let hdr = String::from_utf8_lossy(&raw[..pos]);
                let cl = parse_content_length(&hdr).unwrap_or(0);
                header_end = Some((pos + 4, cl));
            } else if let Some(pos) = raw.windows(2).position(|w| w == b"\n\n") {
                let hdr = String::from_utf8_lossy(&raw[..pos]);
                let cl = parse_content_length(&hdr).unwrap_or(0);
                header_end = Some((pos + 2, cl));
            }
        }
        if let Some((body_start, cl)) = header_end {
            if raw.len() >= body_start.saturating_add(cl) {
                break;
            }
        }
    }
    if raw.is_empty() {
        return None;
    }
    let (body_start, cl) = header_end?;
    let hdr = String::from_utf8_lossy(&raw[..body_start]).into_owned();
    let end = if cl > 0 {
        body_start.saturating_add(cl).min(raw.len())
    } else {
        raw.len()
    };
    let body = String::from_utf8_lossy(&raw[body_start..end]).into_owned();
    Some((hdr, body))
}

fn parse_content_length(headers: &str) -> Option<usize> {
    for line in headers.lines() {
        if let Some((name, val)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                return val.trim().parse::<usize>().ok();
            }
        }
    }
    None
}

fn handle_client(stream: &mut TcpStream, hwnd_raw: isize, msg: u32) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(650)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(650)));

    let Some((req_hdr, body)) = read_full_http_request(stream) else {
        return;
    };

    // Handle CORS & Chromium Private Network Access preflight cleanly
    if req_hdr.starts_with("OPTIONS ") {
        let resp = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Private-Network: true\r\nAccess-Control-Allow-Methods: POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nConnection: close\r\n\r\n";
        let _ = stream.write_all(resp.as_bytes());
        let _ = stream.flush();
        return;
    }

    let mut changed = false;
    let mut pending_json = String::from("{\"commands\":[");

    if let Ok(mut g) = shared().lock() {
        if !body.trim().is_empty() {
            let prev = g.state.clone();
            let prev_fresh = prev.is_fresh();
            let mut next = BridgeState {
                connected: true,
                last_seen: Some(Instant::now()),
                is_video: json_bool(&body, "isVideo").unwrap_or(prev.is_video),
                playing: json_bool(&body, "playing").unwrap_or(prev.playing),
                title: json_str(&body, "title").unwrap_or(prev.title.clone()),
                playback_rate: json_f32(&body, "playbackRate")
                    .unwrap_or(prev.playback_rate)
                    .clamp(0.25, 5.0),
                cc_available: json_bool(&body, "ccAvailable").unwrap_or(false),
                cc_on: json_bool(&body, "ccOn").unwrap_or(false),
                cc_text: json_str(&body, "ccText").unwrap_or_default(),
                quality: json_str(&body, "quality").unwrap_or_default(),
                quality_label: json_str(&body, "qualityLabel").unwrap_or_default(),
                qualities: json_str_array(&body, "qualities"),
                quality_labels: json_str_array(&body, "qualityLabels"),
                pip_active: json_bool(&body, "pipActive").unwrap_or(false),
            };
            if next.qualities.is_empty() && !next.quality.is_empty() {
                next.qualities.push(next.quality.clone());
            }
            changed = !prev_fresh
                || prev.is_video != next.is_video
                || prev.playing != next.playing
                || (prev.playback_rate - next.playback_rate).abs() > 0.01
                || prev.cc_available != next.cc_available
                || prev.cc_on != next.cc_on
                || prev.cc_text != next.cc_text
                || prev.quality != next.quality
                || prev.quality_label != next.quality_label
                || prev.qualities != next.qualities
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
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Private-Network: true\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        pending_json.len(),
        pending_json
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();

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
        assert_eq!(quality_display_label("hd2160"), "2160p");
        assert_eq!(quality_display_label("hd1080"), "1080p");
        assert_eq!(
            quality_button_parts("hd1080", "1080p60 HD"),
            (Some("1080p/60".to_string()), "HD".to_string())
        );
        assert_eq!(
            quality_button_parts("hd720", "720p"),
            (Some("720p".to_string()), "HD".to_string())
        );
        assert_eq!(
            quality_button_parts("hd2160", "2160p60 4K"),
            (Some("2160p/60".to_string()), "4K".to_string())
        );
        assert_eq!(
            quality_button_parts("small", "240p"),
            (None, "240p".to_string())
        );
        assert_eq!(
            quality_button_parts("auto", ""),
            (None, "Auto".to_string())
        );
        assert_eq!(
            parse_content_length("POST /state HTTP/1.1\r\ncontent-length: 123\r\n"),
            Some(123)
        );
    }

    #[test]
    fn reads_split_header_and_body_over_tcp() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind ephemeral");
        let port = listener.local_addr().unwrap().port();
        let body = r#"{"isVideo":true,"playing":true,"title":"Split","playbackRate":1.25}"#;
        let hdr = format!(
            "POST /state HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let srv = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().expect("accept");
            handle_client(&mut conn, 0, 0);
        });
        let mut client = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        client.write_all(hdr.as_bytes()).expect("write hdr");
        client.flush().expect("flush hdr");
        std::thread::sleep(Duration::from_millis(20));
        client.write_all(body.as_bytes()).expect("write body");
        client.flush().expect("flush body");
        let mut resp = String::new();
        client.read_to_string(&mut resp).expect("read resp");
        srv.join().expect("server thread");
        assert!(resp.starts_with("HTTP/1.1 200 OK"), "unexpected resp: {resp}");
        assert!(resp.contains("Access-Control-Allow-Private-Network: true"));
        let st = snapshot();
        assert!(st.is_fresh());
        assert_eq!(st.title, "Split");
    }

    #[test]
    fn live_freshness_updates_without_waiting_for_state_change() {
        let now = Instant::now();
        if let Ok(mut g) = shared().lock() {
            g.state.connected = true;
            g.state.last_seen = Some(now);
        }
        assert!(is_connected_fresh());
    }
}
