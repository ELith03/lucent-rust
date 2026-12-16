//! Lightweight Today's App Screen Time tracker (~0.05 MB RAM, 0 extra threads).
//! Ticked on the existing 1 Hz timer; automatically pauses after 60s of keyboard/mouse inactivity
//! via `GetLastInputInfo`, and persists cleanly per calendar day in `%APPDATA%\lucent-rust\screentime.txt`.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{CloseHandle, HWND, MAX_PATH};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use crate::apps::{shell_display_name, usage_shell_path};
use crate::sysinfo::read_local_datetime;

const IDLE_PAUSE_MS: u32 = 60_000;

fn is_user_active_recently() -> bool {
    unsafe {
        let mut lii = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if GetLastInputInfo(&mut lii) == 0 {
            return true;
        }
        let now = GetTickCount();
        let elapsed = now.wrapping_sub(lii.dwTime);
        // Guard against 1-16ms multi-core tick drift where dwTime slightly exceeds GetTickCount()
        elapsed < IDLE_PAUSE_MS || elapsed > u32::MAX - 5_000
    }
}

fn today_ymd() -> (i32, u32, u32) {
    let (y, m, d, _, _, _, _) = read_local_datetime();
    (y, m, d)
}

fn format_day_key((y, m, d): (i32, u32, u32)) -> String {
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

type UsageEntries = HashMap<String, (String, String, u32)>;

fn add_usage(entries: &mut UsageEntries, path: String, label: String, secs: u32) {
    let entry = entries
        .entry(path.to_ascii_lowercase())
        .or_insert((label, path, 0));
    entry.2 = entry.2.saturating_add(secs);
}

#[derive(Clone, Debug)]
pub struct AppUsageRow {
    pub key: String,
    pub label: String,
    pub launch_path: String,
    pub secs: u32,
}

pub struct ScreenTimeTracker {
    day: (i32, u32, u32),
    entries: UsageEntries, // key -> (label, path, secs)
    ticks_since_save: u32,
    last_fg: (HWND, u32),
    last_key: Option<String>, // None = ignored overlay/unknown for last_fg
}

impl ScreenTimeTracker {
    pub fn load() -> Self {
        let day = today_ymd();
        let day_str = format_day_key(day);
        let mut entries = HashMap::new();
        if let Some(path) = screentime_file() {
            if let Ok(content) = std::fs::read_to_string(path) {
                let mut lines = content.lines();
                if let Some(first) = lines.next() {
                    if first.trim() == day_str {
                        for line in lines {
                            let mut parts = line.splitn(3, '|');
                            if let (Some(secs_s), Some(label), Some(exe_path)) =
                                (parts.next(), parts.next(), parts.next())
                            {
                                if let Ok(secs) = secs_s.trim().parse::<u32>() {
                                    let original = exe_path.trim();
                                    if !original.is_empty() && secs > 0 {
                                        let path = usage_shell_path(original, std::ptr::null_mut())
                                            .unwrap_or_else(|| original.to_string());
                                        let label = if path != original {
                                            shell_display_name(&path)
                                        } else {
                                            None
                                        }
                                        .unwrap_or_else(|| label.trim().to_string());
                                        add_usage(&mut entries, path, label, secs);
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
            last_fg: (std::ptr::null_mut(), 0),
            last_key: None,
        }
    }

    pub fn save(&self) {
        if let Some(path) = screentime_file() {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let mut out = String::with_capacity(512);
            let _ = writeln!(out, "{:04}-{:02}-{:02}", self.day.0, self.day.1, self.day.2);
            for (label, exe_path, secs) in self.entries.values() {
                if *secs > 0 {
                    let clean_lbl = label.replace(['\r', '\n', '|'], " ");
                    let clean_path = exe_path.replace(['\r', '\n', '|'], "");
                    let _ = writeln!(out, "{secs}|{clean_lbl}|{clean_path}");
                }
            }
            let _ = std::fs::write(path, out);
        }
    }

    pub fn reset_today(&mut self) {
        self.day = today_ymd();
        self.entries.clear();
        self.ticks_since_save = 0;
        self.last_fg = (std::ptr::null_mut(), 0);
        self.last_key = None;
        self.save();
    }

    /// Ticks once per second (call inside existing `TIMER_POLL`).
    pub fn tick_1s(&mut self, own_hwnds: &[HWND]) {
        let cur_day = today_ymd();
        if cur_day != self.day {
            self.day = cur_day;
            self.entries.clear();
            self.ticks_since_save = 0;
            self.last_fg = (std::ptr::null_mut(), 0);
            self.last_key = None;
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
            // Fast path (~95%+ of ticks): same foreground window + PID -> 0 syscalls, 0 allocations
            if self.last_fg == (fg, pid) {
                let Some(ref key) = self.last_key else {
                    return;
                };
                if let Some(entry) = self.entries.get_mut(key) {
                    entry.2 = entry.2.saturating_add(1);
                }
            } else {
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
                let leaf = Path::new(&lower).file_name().and_then(|s| s.to_str());
                // Skip lock screen / shell overlays / Lucent itself (exact filename match)
                if matches!(
                    leaf,
                    Some(
                        "lucent-rust.exe"
                            | "shellexperiencehost.exe"
                            | "searchhost.exe"
                            | "lockapp.exe"
                            | "startmenuexperiencehost.exe"
                    )
                ) {
                    self.last_fg = (fg, pid);
                    self.last_key = None;
                    return;
                }
                let path = usage_shell_path(&exe_path, fg);
                let key = path.as_ref().map_or_else(|| lower, |path| path.to_ascii_lowercase());
                if let Some(entry) = self.entries.get_mut(&key) {
                    entry.2 = entry.2.saturating_add(1);
                } else {
                    let label = path.as_deref().and_then(shell_display_name)
                        .unwrap_or_else(|| friendly_exe_label(&exe_path));
                    self.entries.insert(key.clone(), (label, path.unwrap_or(exe_path), 1));
                }
                self.last_fg = (fg, pid);
                self.last_key = Some(key);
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
