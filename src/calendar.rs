//! Pure-Rust calendar date math, per-date quick notes, and Pomodoro Focus Session timer.
//! Zero external crates and negligible RAM overhead (~0 KB idle).

use std::collections::HashMap;
use std::path::PathBuf;

/// Civil calendar date `(year, month 1..=12, day 1..=31)`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Ymd {
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

impl Ymd {
    pub fn key(self) -> (i32, u32, u32) {
        (self.year, self.month, self.day)
    }

    /// Howard Hinnant's exact civil-to-days algorithm (days since 1970-01-01).
    pub fn to_epoch_days(self) -> i64 {
        let y = self.year as i64 - if self.month <= 2 { 1 } else { 0 };
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = (y - era * 400) as u64;
        let m = self.month as u64;
        let d = self.day as u64;
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146097 + doe as i64 - 719468
    }

    /// Day of week: `0 = Sunday .. 6 = Saturday`.
    pub fn weekday(self) -> u32 {
        (self.to_epoch_days() + 4).rem_euclid(7) as u32
    }
}

pub fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

pub fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

pub fn prev_month(year: i32, month: u32) -> (i32, u32) {
    if month <= 1 {
        ((year - 1).max(1970), 12)
    } else {
        (year, month - 1)
    }
}

pub fn next_month(year: i32, month: u32) -> (i32, u32) {
    if month >= 12 {
        ((year + 1).min(2199), 1)
    } else {
        (year, month + 1)
    }
}

pub fn month_full_name(month: u32) -> &'static str {
    const NAMES: [&str; 13] = [
        "",
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    NAMES.get(month as usize).copied().unwrap_or("January")
}

pub fn month_short_name(month: u32) -> &'static str {
    const NAMES: [&str; 13] = [
        "", "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    NAMES.get(month as usize).copied().unwrap_or("Jan")
}

pub fn weekday_full_name(dow: u32) -> &'static str {
    const NAMES: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    NAMES.get(dow as usize).copied().unwrap_or("Monday")
}

#[derive(Copy, Clone, Debug)]
pub struct CalendarCell {
    pub ymd: Ymd,
    pub in_current_month: bool,
}

/// Builds a fixed 6-row × 7-column (`42` cells, Sunday–Saturday) calendar grid for `(year, month)`.
pub fn build_month_grid(year: i32, month: u32) -> [CalendarCell; 42] {
    let first_dow = Ymd {
        year,
        month,
        day: 1,
    }
    .weekday();
    let cur_days = days_in_month(year, month);
    let (py, pm) = prev_month(year, month);
    let prev_days = days_in_month(py, pm);
    let (ny, nm) = next_month(year, month);

    let mut out = [CalendarCell {
        ymd: Ymd {
            year,
            month,
            day: 1,
        },
        in_current_month: true,
    }; 42];

    for (i, slot) in out.iter_mut().enumerate() {
        let idx = i as u32;
        if idx < first_dow {
            let d = prev_days - (first_dow - 1 - idx);
            *slot = CalendarCell {
                ymd: Ymd {
                    year: py,
                    month: pm,
                    day: d,
                },
                in_current_month: false,
            };
        } else if idx < first_dow + cur_days {
            let d = idx - first_dow + 1;
            *slot = CalendarCell {
                ymd: Ymd {
                    year,
                    month,
                    day: d,
                },
                in_current_month: true,
            };
        } else {
            let d = idx - (first_dow + cur_days) + 1;
            *slot = CalendarCell {
                ymd: Ymd {
                    year: ny,
                    month: nm,
                    day: d,
                },
                in_current_month: false,
            };
        }
    }
    out
}

/// Human-friendly relative day countdown (`"Today"`, `"Tomorrow"`, `"In 12 days"`, `"3 days ago"`).
pub fn date_diff_label(selected: Ymd, today: Ymd) -> String {
    let diff = selected.to_epoch_days() - today.to_epoch_days();
    match diff {
        0 => "Today".to_string(),
        1 => "Tomorrow".to_string(),
        -1 => "Yesterday".to_string(),
        d if d > 1 => {
            if d >= 14 && d % 7 == 0 {
                format!("In {} days ({}w)", d, d / 7)
            } else {
                format!("In {d} days")
            }
        }
        d => {
            let ad = -d;
            if ad >= 14 && ad % 7 == 0 {
                format!("{ad} days ago ({}w)", ad / 7)
            } else {
                format!("{ad} days ago")
            }
        }
    }
}

/// One checkable reminder item pinned to a calendar date.
#[derive(Clone, Debug)]
pub struct ReminderItem {
    pub text: String,
    pub done: bool,
}

/// Lightweight per-date checkable reminders stored in `%APPDATA%\lucent-rust\calendar_notes.txt`.
/// Backward-compatible with legacy single-line `YYYY-MM-DD|text` entries!
pub struct CalendarNotes {
    map: HashMap<(i32, u32, u32), Vec<ReminderItem>>,
}

fn notes_file() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(|p| PathBuf::from(p).join("lucent-rust").join("calendar_notes.txt"))
}

impl CalendarNotes {
    pub fn empty() -> Self {
        Self {
            map: HashMap::new(),
        }
    }

    pub fn insert_mem(&mut self, ymd: Ymd, text: &str, done: bool) {
        let list = self.map.entry(ymd.key()).or_default();
        if list.len() < 3 {
            list.push(ReminderItem {
                text: text.to_string(),
                done,
            });
        }
    }

    pub fn load() -> Self {
        let mut map: HashMap<(i32, u32, u32), Vec<ReminderItem>> = HashMap::new();
        if let Some(path) = notes_file() {
            if let Ok(content) = std::fs::read_to_string(path) {
                for line in content.lines() {
                    if let Some((date_part, rest)) = line.split_once('|') {
                        let mut parts = date_part.trim().split('-');
                        if let (Some(ys), Some(ms), Some(ds)) =
                            (parts.next(), parts.next(), parts.next())
                        {
                            if let (Ok(y), Ok(m), Ok(d)) = (
                                ys.parse::<i32>(),
                                ms.parse::<u32>(),
                                ds.parse::<u32>(),
                            ) {
                                if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
                                    continue;
                                }
                                let (done, txt) = if let Some(after) = rest.strip_prefix("1|") {
                                    (true, after)
                                } else if let Some(after) = rest.strip_prefix("0|") {
                                    (false, after)
                                } else {
                                    (false, rest)
                                };
                                let clean = txt.trim();
                                if !clean.is_empty() {
                                    let list = map.entry((y, m, d)).or_default();
                                    if list.len() < 3 {
                                        list.push(ReminderItem {
                                            text: clean.chars().take(64).collect(),
                                            done,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        Self { map }
    }

    pub fn save(&self) {
        if let Some(path) = notes_file() {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let mut entries: Vec<((i32, u32, u32), &Vec<ReminderItem>)> =
                self.map.iter().map(|(&k, v)| (k, v)).collect();
            entries.sort_by_key(|(k, _)| *k);
            let mut out = String::new();
            for ((y, m, d), list) in entries {
                for it in list {
                    let flag = if it.done { 1 } else { 0 };
                    out.push_str(&format!("{y:04}-{m:02}-{d:02}|{flag}|{}\n", it.text));
                }
            }
            let _ = std::fs::write(path, out);
        }
    }

    pub fn list(&self, ymd: Ymd) -> &[ReminderItem] {
        self.map.get(&ymd.key()).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// Returns `(has_any, all_done)` for crisp calendar day dot coloring (cyan = pending, green = all done!).
    pub fn dot_state(&self, ymd: Ymd) -> (bool, bool) {
        match self.map.get(&ymd.key()) {
            Some(v) if !v.is_empty() => (true, v.iter().all(|it| it.done)),
            _ => (false, false),
        }
    }

    pub fn add(&mut self, ymd: Ymd, text: &str) {
        let clean: String = text
            .replace(['\r', '\n', '|'], " ")
            .trim()
            .chars()
            .take(64)
            .collect();
        if clean.is_empty() {
            return;
        }
        let list = self.map.entry(ymd.key()).or_default();
        if list.len() < 3 {
            list.push(ReminderItem {
                text: clean,
                done: false,
            });
            self.save();
        }
    }

    pub fn toggle_done(&mut self, ymd: Ymd, idx: usize) {
        if let Some(list) = self.map.get_mut(&ymd.key()) {
            if let Some(it) = list.get_mut(idx) {
                it.done = !it.done;
                self.save();
            }
        }
    }

    pub fn remove_at(&mut self, ymd: Ymd, idx: usize) {
        if let Some(list) = self.map.get_mut(&ymd.key()) {
            if idx < list.len() {
                list.remove(idx);
                if list.is_empty() {
                    self.map.remove(&ymd.key());
                }
                self.save();
            }
        }
    }
}

/// Built-in Pomodoro / Focus Session countdown timer (driven by the existing 1 Hz `TIMER_POLL`).
pub struct FocusTimer {
    pub duration_mins: u32,
    pub remaining_secs: u32,
    pub running: bool,
    pub finished_ticks: u8,
    pub prev_dnd_before_focus: Option<bool>,
}

impl FocusTimer {
    pub fn new() -> Self {
        Self {
            duration_mins: 25,
            remaining_secs: 25 * 60,
            running: false,
            finished_ticks: 0,
            prev_dnd_before_focus: None,
        }
    }

    pub fn set_preset(&mut self, mins: u32) {
        self.duration_mins = mins.clamp(1, 180);
        self.remaining_secs = self.duration_mins * 60;
        self.running = false;
        self.finished_ticks = 0;
    }

    pub fn reset(&mut self) {
        self.running = false;
        self.remaining_secs = self.duration_mins * 60;
        self.finished_ticks = 0;
    }

    /// Returns `true` on the exact second the timer reaches `00:00`.
    pub fn tick_1s(&mut self) -> bool {
        if self.finished_ticks > 0 {
            self.finished_ticks = self.finished_ticks.saturating_sub(1);
        }
        if !self.running {
            return false;
        }
        if self.remaining_secs > 1 {
            self.remaining_secs -= 1;
            false
        } else {
            self.remaining_secs = 0;
            self.running = false;
            self.finished_ticks = 6;
            true
        }
    }

    pub fn progress_01(&self) -> f32 {
        let total = (self.duration_mins * 60).max(1) as f32;
        let done = total - self.remaining_secs as f32;
        (done / total).clamp(0.0, 1.0)
    }

    pub fn format_mmss(&self) -> String {
        let m = self.remaining_secs / 60;
        let s = self.remaining_secs % 60;
        format!("{m:02}:{s:02}")
    }
}
