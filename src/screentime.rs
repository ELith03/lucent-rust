//! Lightweight Today's App Screen Time tracker (~0.05 MB RAM, 0 extra threads).
//! Ticked on the existing 1 Hz timer; automatically pauses after 60s of keyboard/mouse inactivity
//! via `GetLastInputInfo`, and persists cleanly per calendar day in `%APPDATA%\lucent-rust\screentime.txt`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{CloseHandle, HWND, MAX_PATH};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use crate::apps::wide;
use crate::sysinfo::read_local_datetime;

const IDLE_PAUSE_MS: u32 = 60_000;

#[repr(C)]
struct LastInputInfo {
    cb_size: u32,
    dw_time: u32,
}

type FnGetLastInputInfo = unsafe extern "system" fn(*mut LastInputInfo) -> i32;

fn get_last_input_fn() -> Option<FnGetLastInputInfo> {
    static CACHE: OnceLock<Option<FnGetLastInputInfo>> = OnceLock::new();
    *CACHE.get_or_init(|| unsafe {
        let h = LoadLibraryW(wide("user32.dll").as_ptr());
        if h.is_null() {
            return None;
        }
        let p = GetProcAddress(h, b"GetLastInputInfo\0".as_ptr())?;
        Some(std::mem::transmute::<_, FnGetLastInputInfo>(p))
    })
}

fn is_user_active_recently() -> bool {
    let Some(f) = get_last_input_fn() else {
        return true;
    };
    unsafe {
        let mut lii = LastInputInfo {
            cb_size: std::mem::size_of::<LastInputInfo>() as u32,
            dw_time: 0,
        };
        if f(&mut lii) == 0 {
            return true;
        }
        let now = GetTickCount();
        now.wrapping_sub(lii.dw_time) < IDLE_PAUSE_MS
    }
}

fn today_key() -> String {
    let (y, m, d, _, _, _, _) = read_local_datetime();
    format!("{y:04}-{m:02}-{d:02}")
}

fn screentime_file() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(|p| PathBuf::from(p).join("lucent-rust").join("screentime.txt"))
}

fn friendly_exe_label(path: &str) -> String {
    let stem = Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("App");
    match stem.to_ascii_lowercase().as_str() {
        "chrome" => "Google Chrome".to_string(),
        "msedge" => "Microsoft Edge".to_string(),
        "brave" => "Brave".to_string(),
        "firefox" => "Firefox".to_string(),
        "explorer" => "File Explorer".to_string(),
        "code" => "VS Code".to_string(),
        "windowsterminal" | "wt" => "Terminal".to_string(),
        "powershell" | "pwsh" => "PowerShell".to_string(),
        "cmd" => "Command Prompt".to_string(),
        "telegram" => "Telegram".to_string(),
        "discord" => "Discord".to_string(),
        "spotify" => "Spotify".to_string(),
        "taskmgr" => "Task Manager".to_string(),
        "mstsc" => "Remote Desktop".to_string(),
        "applicationframehost" => "Windows App".to_string(),
        "antigravity" => "Antigravity".to_string(),
        _ => {
            let mut chars = stem.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => "App".to_string(),
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct AppUsageRow {
    pub key: String,
    pub label: String,
    pub launch_path: String,
    pub secs: u32,
}

pub struct ScreenTimeTracker {
    day: String,
    entries: HashMap<String, (String, String, u32)>, // key -> (label, path, secs)
    ticks_since_save: u32,
}

impl ScreenTimeTracker {
    pub fn load() -> Self {
        let day = today_key();
        let mut entries = HashMap::new();
        if let Some(path) = screentime_file() {
            if let Ok(content) = std::fs::read_to_string(path) {
                let mut lines = content.lines();
                if let Some(first) = lines.next() {
                    if first.trim() == day {
                        for line in lines {
                            let mut parts = line.splitn(3, '|');
                            if let (Some(secs_s), Some(label), Some(exe_path)) =
                                (parts.next(), parts.next(), parts.next())
                            {
                                if let Ok(secs) = secs_s.trim().parse::<u32>() {
                                    let key = exe_path.trim().to_ascii_lowercase();
                                    if !key.is_empty() && secs > 0 {
                                        entries.insert(
                                            key,
                                            (
                                                label.trim().to_string(),
                                                exe_path.trim().to_string(),
                                                secs,
                                            ),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        Self {
            day,
            entries,
            ticks_since_save: 0,
        }
    }

    pub fn save(&self) {
        if let Some(path) = screentime_file() {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let mut out = String::with_capacity(512);
            out.push_str(&self.day);
            out.push('\n');
            for (label, exe_path, secs) in self.entries.values() {
                if *secs > 0 {
                    let clean_lbl = label.replace(['\r', '\n', '|'], " ");
                    let clean_path = exe_path.replace(['\r', '\n', '|'], "");
                    out.push_str(&format!("{secs}|{clean_lbl}|{clean_path}\n"));
                }
            }
            let _ = std::fs::write(path, out);
        }
    }

    pub fn reset_today(&mut self) {
        self.day = today_key();
        self.entries.clear();
        self.ticks_since_save = 0;
        self.save();
    }

    /// Ticks once per second (call inside existing `TIMER_POLL`).
    pub fn tick_1s(&mut self, own_hwnds: &[HWND]) {
        let cur_day = today_key();
        if cur_day != self.day {
            self.day = cur_day;
            self.entries.clear();
            self.ticks_since_save = 0;
        }
        if !is_user_active_recently() {
            return;
        }
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_null() || own_hwnds.contains(&fg) {
                return;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(fg, &mut pid);
            if pid == 0 {
                return;
            }
            let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if hproc.is_null() {
                return;
            }
            let mut buf = [0u16; MAX_PATH as usize * 2];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(hproc, 0, buf.as_mut_ptr(), &mut len) != 0;
            CloseHandle(hproc);
            if !ok || len == 0 {
                return;
            }
            let exe_path = String::from_utf16_lossy(&buf[..len as usize]);
            let lower = exe_path.to_ascii_lowercase();
            // Skip lock screen / shell overlays / Lucent itself
            if lower.ends_with("lucent-rust.exe")
                || lower.ends_with("shellexperiencehost.exe")
                || lower.ends_with("searchhost.exe")
                || lower.ends_with("lockapp.exe")
                || lower.ends_with("startmenuexperiencehost.exe")
            {
                return;
            }
            if let Some(entry) = self.entries.get_mut(&lower) {
                entry.2 = entry.2.saturating_add(1);
            } else {
                let lbl = friendly_exe_label(&exe_path);
                self.entries.insert(lower, (lbl, exe_path, 1));
            }
        }
        self.ticks_since_save += 1;
        if self.ticks_since_save >= 60 {
            self.ticks_since_save = 0;
            self.save();
        }
    }

    pub fn total_secs(&self) -> u32 {
        self.entries
            .values()
            .fold(0u32, |acc, (_, _, s)| acc.saturating_add(*s))
    }

    pub fn top_apps(&self, limit: usize) -> Vec<AppUsageRow> {
        let mut rows: Vec<AppUsageRow> = self
            .entries
            .iter()
            .map(|(k, (lbl, path, secs))| AppUsageRow {
                key: k.clone(),
                label: lbl.clone(),
                launch_path: path.clone(),
                secs: *secs,
            })
            .collect();
        rows.sort_by(|a, b| b.secs.cmp(&a.secs).then_with(|| a.label.cmp(&b.label)));
        rows.truncate(limit);
        rows
    }
}

pub fn format_duration_short(secs: u32) -> String {
    let mins = secs / 60;
    let h = mins / 60;
    let m = mins % 60;
    if h > 0 {
        format!("{h}h {m:02}m")
    } else if mins > 0 {
        format!("{mins}m")
    } else {
        format!("{secs}s")
    }
}
