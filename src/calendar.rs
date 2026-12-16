//! Pure-Rust calendar date math, per-date quick notes, and Pomodoro Focus Session timer.
//! Zero external crates and negligible RAM overhead (~0 KB idle).

use std::collections::HashMap;
use std::fmt::Write as _;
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
        (year - 1, 12)
    } else {
        (year, month - 1)
    }
}

pub fn next_month(year: i32, month: u32) -> (i32, u32) {
    if month >= 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    }
}

pub fn prev_day(ymd: Ymd) -> Ymd {
    if ymd.day > 1 {
        Ymd {
            year: ymd.year,
            month: ymd.month,
            day: ymd.day - 1,
        }
    } else {
        let (py, pm) = prev_month(ymd.year, ymd.month);
        Ymd {
            year: py,
            month: pm,
            day: days_in_month(py, pm),
        }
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

/// One checkable reminder item pinned to a calendar date (with optional alarm time `HH:MM`).
#[derive(Clone, Debug)]
pub struct ReminderItem {
    pub id: u64,
    pub text: String,
    pub done: bool,
    pub time_hm: Option<(u8, u8)>, // 24-hour (hour 0..=23, min 0..=59)
    pub fired: bool,               // true once alarm popup already triggered for this time
}

/// Formats `(hour, min)` concisely (`"2:30 PM"` or `"14:30"`).
pub fn format_hm(hm: (u8, u8), use_24h: bool) -> String {
    let (h, m) = hm;
    if use_24h {
        format!("{h:02}:{m:02}")
    } else {
        let (h12, ap) = match h {
            0 => (12, "AM"),
            1..=11 => (h, "AM"),
            12 => (12, "PM"),
            x => (x - 12, "PM"),
        };
        format!("{h12}:{m:02} {ap}")
    }
}

/// Parses optional leading time from inline input:
/// - `"14:30 Standup"` -> `(Some((14, 30)), "Standup")`
/// - `"2:30pm Call Mom"` / `"2:30 PM Call Mom"` -> `(Some((14, 30)), "Call Mom")`
/// - `"9am Gym"` -> `(Some((9, 0)), "Gym")`
/// - `"Buy milk"` -> `(None, "Buy milk")`
pub fn parse_inline_time(raw: &str) -> (Option<(u8, u8)>, String) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (None, String::new());
    }
    let mut iter = trimmed.splitn(2, char::is_whitespace);
    let first = iter.next().unwrap_or("");
    let rest_raw = iter.next().unwrap_or("").trim();

    // Check if second token is standalone "am"/"pm" (e.g. "2:30 pm Standup")
    let (token, after) = {
        let mut r_iter = rest_raw.splitn(2, char::is_whitespace);
        let maybe_ap = r_iter.next().unwrap_or("");
        if maybe_ap.eq_ignore_ascii_case("am") || maybe_ap.eq_ignore_ascii_case("pm") {
            (
                format!("{first}{maybe_ap}"),
                r_iter.next().unwrap_or("").trim(),
            )
        } else {
            (first.to_string(), rest_raw)
        }
    };

    if let Some(hm) = parse_time_token(&token) {
        if !after.is_empty() {
            return (Some(hm), after.to_string());
        }
    }
    (None, trimmed.to_string())
}

fn parse_time_token(tok: &str) -> Option<(u8, u8)> {
    let low = tok.trim().to_ascii_lowercase();
    let (ampm, core) = if let Some(c) = low.strip_suffix("am") {
        (Some(false), c)
    } else if let Some(c) = low.strip_suffix("pm") {
        (Some(true), c)
    } else {
        (None, low.as_str())
    };

    let (h, m) = if let Some((hs, ms)) = core.split_once(':') {
        if ms.len() != 2 {
            return None;
        }
        (hs.parse::<u8>().ok()?, ms.parse::<u8>().ok()?)
    } else if ampm.is_some() {
        (core.parse::<u8>().ok()?, 0u8)
    } else {
        return None;
    };

    if m > 59 {
        return None;
    }
    match ampm {
        Some(false) => {
            if !(1..=12).contains(&h) {
                return None;
            }
            Some((if h == 12 { 0 } else { h }, m))
        }
        Some(true) => {
            if !(1..=12).contains(&h) {
                return None;
            }
            Some((if h == 12 { 12 } else { h + 12 }, m))
        }
        None => {
            if h > 23 {
                return None;
            }
            Some((h, m))
        }
    }
}

/// Adds `add_mins` to `(ymd, hh, mm)` cleanly handling midnight/month/year rollover!
pub fn add_minutes_to_datetime(ymd: Ymd, hh: u8, mm: u8, add_mins: u32) -> (Ymd, u8, u8) {
    let total_m = (hh as u32) * 60 + (mm as u32) + add_mins;
    let extra_days = total_m / (24 * 60);
    let rem_m = total_m % (24 * 60);
    let mut cur = ymd;
    for _ in 0..extra_days {
        let dim = days_in_month(cur.year, cur.month);
        if cur.day < dim {
            cur.day += 1;
        } else {
            let (ny, nm) = next_month(cur.year, cur.month);
            cur = Ymd {
                year: ny,
                month: nm,
                day: 1,
            };
        }
    }
    (cur, (rem_m / 60) as u8, (rem_m % 60) as u8)
}

/// Unlimited per-date checkable & timed reminders stored in `%APPDATA%\lucent-rust\calendar_notes.txt`.
/// Backward-compatible with legacy `YYYY-MM-DD|text` and `YYYY-MM-DD|0|text` entries!
pub struct CalendarNotes {
    map: HashMap<(i32, u32, u32), Vec<ReminderItem>>,
    next_id: u64,
}

fn notes_file() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(|p| PathBuf::from(p).join("lucent-rust").join("calendar_notes.txt"))
}

fn sort_reminders(list: &mut [ReminderItem]) {
    list.sort_by_key(|it| match it.time_hm {
        Some((h, m)) => (0u8, h, m, it.id),
        None => (1u8, 25, 0, it.id),
    });
}

impl CalendarNotes {
    pub fn empty() -> Self {
        Self {
            map: HashMap::new(),
            next_id: 1,
        }
    }

    pub fn insert_mem(&mut self, ymd: Ymd, text: &str, done: bool, time_hm: Option<(u8, u8)>) {
        let id = self.next_id;
        self.next_id += 1;
        let list = self.map.entry(ymd.key()).or_default();
        list.push(ReminderItem {
            id,
            text: text.to_string(),
            done,
            time_hm,
            fired: false,
        });
        sort_reminders(list);
    }

    pub fn load() -> Self {
        let mut s = Self::empty();
        if let Some(path) = notes_file() {
            if let Ok(content) = std::fs::read_to_string(path) {
                for line in content.lines() {
                    let Some((date_part, rest)) = line.split_once('|') else {
                        continue;
                    };
                    let mut parts = date_part.trim().split('-');
                    let (Some(ys), Some(ms), Some(ds)) = (parts.next(), parts.next(), parts.next())
                    else {
                        continue;
                    };
                    let (Ok(y), Ok(m), Ok(d)) = (
                        ys.parse::<i32>(),
                        ms.parse::<u32>(),
                        ds.parse::<u32>(),
                    ) else {
                        continue;
                    };
                    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
                        continue;
                    }

                    // v2.1 format: done|HH:MM|fired|text  OR legacy: done|text  OR legacy: text
                    let mut segs = rest.splitn(4, '|');
                    let s0 = segs.next().unwrap_or("");
                    let s1 = segs.next();
                    let s2 = segs.next();
                    let s3 = segs.next();

                    let (done, time_hm, fired, txt) =
                        if let (Some(tm_s), Some(f_s), Some(text_s)) = (s1, s2, s3) {
                            if (s0 == "0" || s0 == "1") && (f_s == "0" || f_s == "1") {
                                let hm = if tm_s == "--:--" {
                                    None
                                } else {
                                    parse_time_token(tm_s)
                                };
                                (s0 == "1", hm, f_s == "1", text_s)
                            } else if s0 == "0" || s0 == "1" {
                                (s0 == "1", None, false, &rest[2..])
                            } else {
                                (false, None, false, rest)
                            }
                        } else if s0 == "0" || s0 == "1" {
                            (s0 == "1", None, false, rest.get(2..).unwrap_or(""))
                        } else {
                            (false, None, false, rest)
                        };

                    let clean = txt.trim();
                    if !clean.is_empty() {
                        let id = s.next_id;
                        s.next_id += 1;
                        let list = s.map.entry((y, m, d)).or_default();
                        list.push(ReminderItem {
                            id,
                            text: clean.chars().take(160).collect(),
                            done,
                            time_hm,
                            fired,
                        });
                    }
                }
                for list in s.map.values_mut() {
                    sort_reminders(list);
                }
            }
        }
        s
    }

    pub fn save(&self) {
        if let Some(path) = notes_file() {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let mut entries: Vec<((i32, u32, u32), &Vec<ReminderItem>)> =
                self.map.iter().map(|(&k, v)| (k, v)).collect();
            entries.sort_by_key(|(k, _)| *k);
            let mut out = String::with_capacity(entries.len().saturating_mul(64));
            for ((y, m, d), list) in entries {
                for it in list {
                    let df = if it.done { 1 } else { 0 };
                    let ff = if it.fired { 1 } else { 0 };
                    match it.time_hm {
                        Some((h, mn)) => {
                            let _ = writeln!(
                                out,
                                "{y:04}-{m:02}-{d:02}|{df}|{h:02}:{mn:02}|{ff}|{}",
                                it.text
                            );
                        }
                        None => {
                            let _ = writeln!(
                                out,
                                "{y:04}-{m:02}-{d:02}|{df}|--:--|{ff}|{}",
                                it.text
                            );
                        }
                    }
                }
            }
            let tmp = path.with_extension("txt.tmp");
            if std::fs::write(&tmp, &out).is_ok() {
                if std::fs::rename(&tmp, &path).is_err() {
                    let _ = std::fs::write(&path, &out);
                    let _ = std::fs::remove_file(&tmp);
                }
            } else {
                let _ = std::fs::write(&path, &out);
            }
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

    pub fn add_with_time(&mut self, ymd: Ymd, raw_text: &str, explicit_time: Option<(u8, u8)>) {
        let (parsed_tm, clean_body) = parse_inline_time(raw_text);
        let time_hm = parsed_tm.or(explicit_time);
        let clean: String = clean_body
            .replace(['\r', '\n', '|'], " ")
            .trim()
            .chars()
            .take(160)
            .collect();
        if clean.is_empty() {
            return;
        }
        let id = self.next_id;
        self.next_id += 1;
        let list = self.map.entry(ymd.key()).or_default();
        list.push(ReminderItem {
            id,
            text: clean,
            done: false,
            time_hm,
            fired: false,
        });
        sort_reminders(list);
        self.save();
    }

    pub fn update_by_id(
        &mut self,
        ymd: Ymd,
        id: u64,
        raw_text: &str,
        explicit_time: Option<(u8, u8)>,
    ) {
        let (parsed_tm, clean_body) = parse_inline_time(raw_text);
        let time_hm = parsed_tm.or(explicit_time);
        let clean: String = clean_body
            .replace(['\r', '\n', '|'], " ")
            .trim()
            .chars()
            .take(160)
            .collect();
        if clean.is_empty() {
            return;
        }
        if let Some(list) = self.map.get_mut(&ymd.key()) {
            if let Some(it) = list.iter_mut().find(|r| r.id == id) {
                it.text = clean;
                if it.time_hm != time_hm {
                    it.time_hm = time_hm;
                    it.fired = false;
                }
                sort_reminders(list);
                self.save();
            }
        }
    }

    pub fn toggle_done_by_id(&mut self, ymd: Ymd, id: u64) {
        if let Some(list) = self.map.get_mut(&ymd.key()) {
            if let Some(it) = list.iter_mut().find(|r| r.id == id) {
                it.done = !it.done;
                self.save();
            }
        }
    }

    pub fn remove_by_id(&mut self, ymd: Ymd, id: u64) {
        if let Some(list) = self.map.get_mut(&ymd.key()) {
            if let Some(pos) = list.iter().position(|r| r.id == id) {
                list.remove(pos);
                if list.is_empty() {
                    self.map.remove(&ymd.key());
                }
                self.save();
            }
        }
    }

    /// Checks whether any unchecked, unfired timed reminder on `today` (or yesterday's last 15 mins
    /// across midnight!) is due now (within 15-min grace window).
    pub fn take_due_reminder(&mut self, today: Ymd, hh: u8, mm: u8) -> Option<ReminderItem> {
        let now_mins = (hh as i32) * 60 + (mm as i32);
        let mut fired_item: Option<ReminderItem> = None;

        // Handle midnight grace window (e.g., 23:55 reminder when waking at 00:02)
        if now_mins < 15 {
            let yest = prev_day(today);
            let min_rem = 1440 - (15 - now_mins);
            if let Some(list) = self.map.get_mut(&yest.key()) {
                for it in list.iter_mut() {
                    if it.done || it.fired {
                        continue;
                    }
                    if let Some((rh, rm)) = it.time_hm {
                        let rem_mins = (rh as i32) * 60 + (rm as i32);
                        if rem_mins >= min_rem {
                            it.fired = true;
                            fired_item = Some(it.clone());
                            break;
                        }
                    }
                }
            }
        }

        if fired_item.is_none() {
            if let Some(list) = self.map.get_mut(&today.key()) {
                for it in list.iter_mut() {
                    if it.done || it.fired {
                        continue;
                    }
                    if let Some((rh, rm)) = it.time_hm {
                        let rem_mins = (rh as i32) * 60 + (rm as i32);
                        if rem_mins <= now_mins && (now_mins - rem_mins) <= 15 {
                            it.fired = true;
                            fired_item = Some(it.clone());
                            break;
                        }
                    }
                }
            }
        }
        if fired_item.is_some() {
            self.save();
        }
        fired_item
    }

    pub fn mark_done_by_id(&mut self, id: u64) {
        let mut changed = false;
        for list in self.map.values_mut() {
            if let Some(it) = list.iter_mut().find(|r| r.id == id) {
                it.done = true;
                it.fired = true;
                changed = true;
                break;
            }
        }
        if changed {
            self.save();
        }
    }

    /// Snoozes a reminder by `snooze_mins` from the current local time (even across midnight!).
    pub fn snooze_by_id(&mut self, id: u64, now_ymd: Ymd, now_h: u8, now_m: u8, snooze_mins: u8) {
        let mut found: Option<((i32, u32, u32), usize)> = None;
        for (&k, list) in &self.map {
            if let Some(idx) = list.iter().position(|r| r.id == id) {
                found = Some((k, idx));
                break;
            }
        }
        let Some((old_key, idx)) = found else {
            return;
        };
        let Some(old_list) = self.map.get_mut(&old_key) else {
            return;
        };
        let mut item = old_list.remove(idx);
        if old_list.is_empty() {
            self.map.remove(&old_key);
        }
        let (new_ymd, nh, nm) =
            add_minutes_to_datetime(now_ymd, now_h, now_m, snooze_mins.max(1) as u32);
        item.done = false;
        item.fired = false;
        item.time_hm = Some((nh, nm));
        let dest = self.map.entry(new_ymd.key()).or_default();
        dest.push(item);
        sort_reminders(dest);
        self.save();
    }
}

/// Built-in customizable Focus / Pomodoro countdown timer (driven by existing 1 Hz `TIMER_POLL`).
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

    /// Adjusts custom focus duration (`1..=180` minutes) cleanly via `-` / `+` buttons or mouse wheel.
    pub fn adjust_mins(&mut self, delta: i32) {
        let next = (self.duration_mins as i32 + delta).clamp(1, 180) as u32;
        self.duration_mins = next;
        if !self.running {
            self.remaining_secs = self.duration_mins * 60;
        } else {
            self.remaining_secs = self.remaining_secs.min(self.duration_mins * 60);
        }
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
