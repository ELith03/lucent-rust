//! Pure-Rust Liquid Glass UI renderer matching Lucent's design tokens:
//! - 135° Liquid Glass specular rim + top specular lip + inset glass widget capsules
//! - Exact Mexican-hat 60 FPS icon magnification (`MAG_PROFILE = [1.34, 0.84, 0.92, 1.0]`)
//! - Crisp native Segoe UI TrueType rasterizer with exact premultiplied alpha coverage
//! - Bilinear high-quality 32-bit app icon scaling + floating tooltip pill
//! - Liquid-Glass Quick App Search & Launcher renderer

use std::cell::{Cell, RefCell};
use std::f32::consts::PI;
use std::fmt::Write as _;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};

use windows_sys::Win32::Foundation::{RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
    GetTextExtentPoint32W, SelectObject, SetBkColor, SetBkMode, SetTextColor, ANTIALIASED_QUALITY,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
    DIB_RGB_COLORS, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_TOP, FF_SWISS,
    FW_NORMAL, HBITMAP, HDC, HFONT, HGDIOBJ, OPAQUE, OUT_DEFAULT_PRECIS,
};

use crate::aimonitor::{now_unix_secs, AiMonitorConfig, AiProvider, AuthStatus, ProviderQuota};
use crate::apps::{wide, DockItem, IconCache, IconRgba, SearchEntry, TrayEntry, WindowEntry};
use crate::audio_mixer::{exe_stem_lower_from_path, AudioMixerSnapshot, DockAudioIndicators};
use crate::calendar::{
    build_month_grid, date_diff_label, format_hm, month_full_name, month_short_name,
    weekday_full_name, CalendarNotes, FocusTimer, ReminderItem, Ymd,
};
use crate::media::{format_media_time, MediaSnapshot};
use crate::optimizer::{MemHealth, OptSortBy, OptimizeOptions, PowerMode, TopAppEntry};
use crate::osd::OsdKind;
use crate::screentime::{format_duration_short, AppUsageRow};
use crate::speedtest::{SpeedPhase, SpeedTestSnapshot};
use crate::sysinfo::{
    BtDevice, ClockFormat, DriveInfo, DriveKind, NetSpeedSample, SysSnapshot, WifiNetwork,
};

// Lucent design constants (96 DPI logical pixels)
pub const PILL_HEIGHT: i32 = 50;
pub const PILL_RADIUS: f32 = 22.0;
pub const MAG_HEADROOM: i32 = 34; // Space above pill for magnified icons + floating tooltip pill
pub const SHADOW_PAD_X: i32 = 14;
pub const SHADOW_PAD_BOT: i32 = 12;

pub const SLOT_W: f32 = 38.0;
pub const SLOT_GAP: f32 = 6.0;
pub const ICON_BASE: f32 = 30.0;
pub const MAG_PROFILE: [f32; 4] = [1.34, 0.84, 0.92, 1.0];
pub const MAG_LIFT: f32 = 5.0;

thread_local! {
    /// Active UI scale factor (`monitor_dpi / 96.0 * dock_size_pct / 100.0`).
    /// Keeps all logical geometry identical while rasterizing vectors, SDFs, icons, and TrueType text
    /// natively at full HiDPI physical resolution (1.0 on 100% 96 DPI, 1.5 on 150% 144 DPI, etc.).
    static RENDER_SCALE: Cell<f32> = const { Cell::new(1.0) };
}

pub fn set_render_scale(scale: f32) {
    RENDER_SCALE.with(|c| c.set(scale.clamp(0.75, 3.0)));
}

#[inline(always)]
pub fn render_scale() -> f32 {
    RENDER_SCALE.with(|c| c.get())
}

#[inline(always)]
pub fn scale_px(logical: i32) -> i32 {
    if logical <= 0 {
        return 0;
    }
    let s = render_scale();
    if (s - 1.0).abs() < 0.001 {
        logical
    } else {
        ((logical as f32) * s).round().max(1.0) as i32
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DockHit {
    None,
    StartBtn,
    App(usize),
    TrayBtn,
    TermBtn,
    AiBtn,
    UsageBtn,
    Battery,
    Volume,
    SysStats,
    Clock,
    PinDock,
    ShowDesktop,
    PillBg,
}

/// Computed hitboxes & dimensions of the floating dock.
#[derive(Clone, Debug)]
pub struct DockMetrics {
    pub canvas_w: i32,
    pub canvas_h: i32,
    pub pill_x: i32,
    pub pill_y: i32,
    pub pill_w: i32,
    pub pill_h: i32,

    pub start_rect: [f32; 4], // x, y, w, h
    pub apps_start_x: f32,
    pub apps_count: usize,
    pub tray_rect: [f32; 4],
    pub term_rect: [f32; 4],
    pub ai_rect: [f32; 4],
    pub usage_rect: [f32; 4],
    pub stats_rect: [f32; 4],
    pub bat_rect: [f32; 4],
    pub vol_rect: [f32; 4],
    pub clock_rect: [f32; 4],
    pub pin_rect: [f32; 4],
    pub desktop_rect: [f32; 4],
}

/// Computes comfortable logical width for the dock clock capsule based on active time/date format.
pub fn clock_w_for_format(fmt: ClockFormat) -> f32 {
    let mut w = 82.0f32;
    if fmt.show_seconds {
        w = w.max(if fmt.use_24h { 86.0 } else { 98.0 });
    }
    if fmt.show_year {
        w = w.max(if fmt.show_day { 114.0 } else { 90.0 });
    }
    w
}

impl DockMetrics {
    pub fn compute(
        app_count: usize,
        has_battery: bool,
        max_screen_w: i32,
        clock_w: f32,
    ) -> Self {
        let pad_left = 10.0f32;
        let pad_right = 6.0f32;
        let start_w = 38.0f32;
        let sep_w = 13.0f32;
        let apps_w = if app_count == 0 {
            40.0
        } else {
            (app_count as f32) * SLOT_W + ((app_count - 1) as f32) * SLOT_GAP
        };

        let tray_w = 26.0f32;
        let util_w = 26.0f32;
        let cpu_ram_w = 96.0f32;
        let bat_w = if has_battery { 44.0f32 } else { 0.0 };
        let vol_w = 50.0f32;
        let stats_w = cpu_ram_w + bat_w + vol_w + 8.0;
        let clock_w = clock_w.clamp(82.0, 118.0);
        let desktop_w = 15.0f32;

        let raw_pill_w = pad_left
            + start_w
            + sep_w
            + apps_w
            + sep_w
            + tray_w
            + 4.0
            + util_w
            + 5.0
            + stats_w
            + 5.0
            + clock_w
            + 9.0
            + desktop_w
            + pad_right;
        let max_pill_w = (max_screen_w - 28).max(360) as f32;
        let pill_w = raw_pill_w.min(max_pill_w).round() as i32;
        let pill_h = PILL_HEIGHT;

        let pill_x = SHADOW_PAD_X;
        let pill_y = MAG_HEADROOM;
        let canvas_w = pill_w + SHADOW_PAD_X * 2;
        let canvas_h = MAG_HEADROOM + pill_h + SHADOW_PAD_BOT;

        let card_y = pill_y as f32 + 5.0;
        let card_h = pill_h as f32 - 10.0;

        let start_x = pill_x as f32 + pad_left;
        let apps_start_x = start_x + start_w + sep_w;

        let desktop_x = (pill_x + pill_w) as f32 - pad_right - desktop_w;
        let clock_x = desktop_x - 9.0 - clock_w;
        let stats_x = clock_x - 5.0 - stats_w;
        let vol_x = stats_x + stats_w - vol_w - 2.0;
        let bat_x = if has_battery { vol_x - bat_w } else { vol_x };
        let util_x = stats_x - 5.0 - util_w;
        let tray_x = util_x - 4.0 - tray_w;

        // Top-edge pop-up tab centered right above the `|` divider between Clock and Show Desktop
        let sep_cx = desktop_x - 4.5;
        let pin_w = 22.0f32;
        let pin_h = 19.0f32;
        let pin_rect = [sep_cx - pin_w * 0.5, pill_y as f32 - 10.0, pin_w, pin_h];

        let half_btn_h = 19.0f32;
        Self {
            canvas_w,
            canvas_h,
            pill_x,
            pill_y,
            pill_w,
            pill_h,
            start_rect: [start_x, card_y, start_w, card_h],
            apps_start_x,
            apps_count: app_count,
            tray_rect: [tray_x, card_y, tray_w, half_btn_h],
            term_rect: [tray_x, card_y + half_btn_h + 2.0, tray_w, half_btn_h],
            ai_rect: [util_x, card_y, util_w, half_btn_h],
            usage_rect: [util_x, card_y + half_btn_h + 2.0, util_w, half_btn_h],
            stats_rect: [stats_x, card_y, stats_w, card_h],
            bat_rect: [bat_x, card_y, bat_w, card_h],
            vol_rect: [vol_x, card_y, vol_w, card_h],
            clock_rect: [clock_x, card_y, clock_w, card_h],
            pin_rect,
            desktop_rect: [desktop_x, card_y, desktop_w, card_h],
        }
    }

    pub fn app_center_x(&self, idx: usize) -> f32 {
        self.apps_start_x + (idx as f32) * (SLOT_W + SLOT_GAP) + SLOT_W * 0.5
    }

    pub fn hit_test(&self, px: f32, py: f32, show_pin_tab: bool) -> DockHit {
        let in_r = |r: [f32; 4]| {
            r[2] > 0.0 && px >= r[0] && px <= r[0] + r[2] && py >= r[1] && py <= r[1] + r[3]
        };

        // Allow hitting slightly elevated magnified icons inside headroom, clamped before right widgets
        if py >= (self.pill_y as f32 - 10.0) && py <= (self.pill_y + self.pill_h) as f32 {
            let max_apps_x = self.tray_rect[0] - 10.0;
            let raw_end_x = self.apps_start_x
                + (self.apps_count as f32) * (SLOT_W + SLOT_GAP)
                - SLOT_GAP;
            let apps_end_x = raw_end_x.min(max_apps_x);
            let half_gap = SLOT_GAP * 0.5;
            if self.apps_count > 0
                && px >= self.apps_start_x - half_gap
                && px <= apps_end_x + half_gap
                && px < max_apps_x
            {
                let rel = px - (self.apps_start_x - half_gap);
                let idx = (rel / (SLOT_W + SLOT_GAP)).floor() as isize;
                if idx >= 0
                    && (idx as usize) < self.apps_count
                    && self.app_center_x(idx as usize) + SLOT_W * 0.5 <= self.tray_rect[0] - 12.0
                {
                    return DockHit::App(idx as usize);
                }
            }
        }

        // Check top-edge Auto-Hide/Pin toggle tab BEFORE Clock/ShowDesktop so it's always easy to click!
        if show_pin_tab && in_r(self.pin_rect) {
            return DockHit::PinDock;
        }
        if in_r(self.start_rect) {
            return DockHit::StartBtn;
        }
        if in_r(self.tray_rect) {
            return DockHit::TrayBtn;
        }
        if in_r(self.term_rect) {
            return DockHit::TermBtn;
        }
        if in_r(self.ai_rect) {
            return DockHit::AiBtn;
        }
        if in_r(self.usage_rect) {
            return DockHit::UsageBtn;
        }
        if self.vol_rect[2] > 0.0
            && px >= self.vol_rect[0]
            && px <= self.stats_rect[0] + self.stats_rect[2]
            && py >= self.vol_rect[1]
            && py <= self.vol_rect[1] + self.vol_rect[3]
        {
            return DockHit::Volume;
        }
        if in_r(self.bat_rect) {
            return DockHit::Battery;
        }
        if in_r(self.stats_rect) {
            return DockHit::SysStats;
        }
        if in_r(self.clock_rect) {
            return DockHit::Clock;
        }
        if in_r(self.desktop_rect)
            || (px >= self.desktop_rect[0] - 2.0
                && px <= (self.pill_x + self.pill_w) as f32
                && py >= self.pill_y as f32
                && py <= (self.pill_y + self.pill_h) as f32)
        {
            return DockHit::ShowDesktop;
        }
        if px >= self.pill_x as f32
            && px <= (self.pill_x + self.pill_w) as f32
            && py >= self.pill_y as f32
            && py <= (self.pill_y + self.pill_h) as f32
        {
            return DockHit::PillBg;
        }
        DockHit::None
    }
}

/// Critically-damped spring magnification step (from Lucent's `magnify.ts`).
pub fn magnify_scale(distance_in_slots: f32) -> f32 {
    let x = distance_in_slots.abs();
    let last = (MAG_PROFILE.len() - 1) as f32;
    if !x.is_finite() || x >= last {
        return 1.0;
    }
    let i = x.floor() as usize;
    let frac = x - i as f32;
    let k = (1.0 - (PI * frac).cos()) * 0.5;
    MAG_PROFILE[i] + (MAG_PROFILE[i + 1] - MAG_PROFILE[i]) * k
}

/// Tiny zero-allocation stack string for hot-path telemetry labels (`CPU 12%`, `RAM 48%`, `96%`).
struct StackStr {
    buf: [u8; 32],
    len: usize,
}

impl StackStr {
    #[inline]
    fn new() -> Self {
        Self {
            buf: [0; 32],
            len: 0,
        }
    }

    #[inline]
    fn as_str(&self) -> &str {
        // Only valid UTF-8 written via fmt::Write
        unsafe { std::str::from_utf8_unchecked(&self.buf[..self.len]) }
    }
}

impl std::fmt::Write for StackStr {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let avail = self.buf.len().saturating_sub(self.len);
        let bytes = s.as_bytes();
        let mut n = bytes.len().min(avail);
        while n > 0 && !s.is_char_boundary(n) {
            n -= 1;
        }
        self.buf[self.len..self.len + n].copy_from_slice(&bytes[..n]);
        self.len += n;
        Ok(())
    }
}

/// Encodes `s` into UTF-16 on the stack for short strings (zero heap allocations on hot paths).
#[inline]
fn with_wide<R>(s: &str, f: impl FnOnce(&[u16]) -> R) -> R {
    let mut stack = [0u16; 128];
    let mut len = 0usize;
    let mut fits = true;
    for unit in s.encode_utf16() {
        if len >= stack.len() {
            fits = false;
            break;
        }
        stack[len] = unit;
        len += 1;
    }
    if fits {
        f(&stack[..len])
    } else {
        let heap = wide(s);
        f(&heap[..heap.len().saturating_sub(1)])
    }
}

/// Reusable crisp Segoe UI TrueType rasterizer (~35 KB total RAM).
pub struct TextPainter {
    dc: HDC,
    bmp: HBITMAP,
    old_bmp: HGDIOBJ,
    old_font: HGDIOBJ,
    bits: *mut u8,
    buf_w: i32,
    buf_h: i32,
    scale: f32,
    gamma_lut: [u8; 256],
    pub font_speed_40: HFONT,
    pub font_hero_26: HFONT,
    pub font_stat_18: HFONT,
    pub font_bold_13: HFONT,
    pub font_semi_12: HFONT,
    pub font_reg_11: HFONT,
    pub font_small_10: HFONT,
    pub font_micro_8: HFONT,
}

impl TextPainter {
    unsafe fn make_font(face: &str, height: i32, weight: u32) -> HFONT {
        let name = wide(face);
        CreateFontW(
            -height,
            0,
            0,
            0,
            weight as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            ANTIALIASED_QUALITY as u32,
            (DEFAULT_PITCH | FF_SWISS) as u32,
            name.as_ptr(),
        )
    }

    pub unsafe fn new() -> Self {
        let scale = render_scale();
        let buf_w = ((360.0 * scale).ceil() as i32).max(360);
        let buf_h = ((56.0 * scale).ceil() as i32).max(56);
        let dc = CreateCompatibleDC(null_mut());
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: buf_w,
                biHeight: -buf_h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [std::mem::zeroed(); 1],
        };
        let mut bits: *mut std::ffi::c_void = null_mut();
        let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        let old_bmp = SelectObject(dc, bmp as _);
        SetBkMode(dc, OPAQUE as i32);
        SetBkColor(dc, 0x0000_0000);
        SetTextColor(dc, 0x00FF_FFFF);

        // Precomputed sRGB gamma trim LUT (100% bit-exact replacement for per-pixel powf(1.30))
        let mut gamma_lut = [0u8; 256];
        for (i, slot) in gamma_lut.iter_mut().enumerate().skip(1) {
            *slot = (((i as f32 / 255.0).powf(1.30)) * 255.0 + 0.5) as u8;
        }

        let sh = |pt: i32| ((pt as f32) * scale).round().max(6.0) as i32;
        // Windows 11 Segoe UI Variable Text at Regular (FW_NORMAL = 400) — light, clean, crisp!
        let font_speed_40 = Self::make_font("Segoe UI Variable Display", sh(40), FW_NORMAL);
        let font_hero_26 = Self::make_font("Segoe UI Variable Display", sh(26), FW_NORMAL);
        let font_stat_18 = Self::make_font("Segoe UI Variable Display", sh(18), FW_NORMAL);
        let font_bold_13 = Self::make_font("Segoe UI Variable Text", sh(14), FW_NORMAL);
        let font_semi_12 = Self::make_font("Segoe UI Variable Text", sh(12), FW_NORMAL);
        let font_reg_11 = Self::make_font("Segoe UI Variable Text", sh(11), FW_NORMAL);
        let font_small_10 = Self::make_font("Segoe UI Variable Small", sh(10), FW_NORMAL);
        let font_micro_8 = Self::make_font("Segoe UI Variable Small", sh(8), FW_NORMAL);
        let old_font = SelectObject(dc, font_small_10 as _);

        Self {
            dc,
            bmp,
            old_bmp,
            old_font,
            bits: bits as *mut u8,
            buf_w,
            buf_h,
            scale,
            gamma_lut,
            font_speed_40,
            font_hero_26,
            font_stat_18,
            font_bold_13,
            font_semi_12,
            font_reg_11,
            font_small_10,
            font_micro_8,
        }
    }

    /// Rebuilds TrueType Segoe UI fonts and scratch surface natively whenever DPI or Dock Size changes.
    pub unsafe fn ensure_scale(&mut self, scale: f32) {
        let clamped = scale.clamp(0.75, 3.0);
        if (self.scale - clamped).abs() < 0.005 {
            return;
        }
        self.scale = clamped;
        let buf_w = ((360.0 * clamped).ceil() as i32).max(360);
        let buf_h = ((56.0 * clamped).ceil() as i32).max(56);

        if !self.dc.is_null() {
            if !self.old_font.is_null() {
                SelectObject(self.dc, self.old_font);
            }
            if !self.old_bmp.is_null() {
                SelectObject(self.dc, self.old_bmp);
            }
        }
        DeleteObject(self.font_speed_40 as _);
        DeleteObject(self.font_hero_26 as _);
        DeleteObject(self.font_stat_18 as _);
        DeleteObject(self.font_bold_13 as _);
        DeleteObject(self.font_semi_12 as _);
        DeleteObject(self.font_reg_11 as _);
        DeleteObject(self.font_small_10 as _);
        DeleteObject(self.font_micro_8 as _);
        if !self.bmp.is_null() {
            DeleteObject(self.bmp as _);
            self.bmp = null_mut();
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: buf_w,
                biHeight: -buf_h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [std::mem::zeroed(); 1],
        };
        let mut bits: *mut std::ffi::c_void = null_mut();
        self.bmp = CreateDIBSection(self.dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        self.bits = bits as *mut u8;
        self.buf_w = buf_w;
        self.buf_h = buf_h;
        self.old_bmp = SelectObject(self.dc, self.bmp as _);

        let sh = |pt: i32| ((pt as f32) * clamped).round().max(6.0) as i32;
        self.font_speed_40 = Self::make_font("Segoe UI Variable Display", sh(40), FW_NORMAL);
        self.font_hero_26 = Self::make_font("Segoe UI Variable Display", sh(26), FW_NORMAL);
        self.font_stat_18 = Self::make_font("Segoe UI Variable Display", sh(18), FW_NORMAL);
        self.font_bold_13 = Self::make_font("Segoe UI Variable Text", sh(14), FW_NORMAL);
        self.font_semi_12 = Self::make_font("Segoe UI Variable Text", sh(12), FW_NORMAL);
        self.font_reg_11 = Self::make_font("Segoe UI Variable Text", sh(11), FW_NORMAL);
        self.font_small_10 = Self::make_font("Segoe UI Variable Small", sh(10), FW_NORMAL);
        self.font_micro_8 = Self::make_font("Segoe UI Variable Small", sh(8), FW_NORMAL);
        self.old_font = SelectObject(self.dc, self.font_small_10 as _);
    }

    pub unsafe fn measure(&self, font: HFONT, text: &str) -> (i32, i32) {
        if text.is_empty() {
            return (0, 12);
        }
        with_wide(text, |wtext| {
            SelectObject(self.dc, font as _);
            let mut sz: SIZE = std::mem::zeroed();
            GetTextExtentPoint32W(self.dc, wtext.as_ptr(), wtext.len() as i32, &mut sz);
            let inv = 1.0 / self.scale.max(0.5);
            ((sz.cx as f32 * inv).round() as i32, (sz.cy as f32 * inv).round() as i32)
        })
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_impl(
        &self,
        dst: &mut [u8],
        cw: i32,
        ch: i32,
        font: HFONT,
        text: &str,
        x: i32,
        y: i32,
        color_rgba: [u8; 4],
        max_w: Option<i32>,
        center_x: Option<f32>,
    ) {
        if text.is_empty() || self.bits.is_null() {
            return;
        }
        let s = self.scale;
        let pw = scale_px(cw);
        let ph = scale_px(ch);
        if pw <= 0 || ph <= 0 || dst.len() < (pw * ph * 4) as usize {
            return;
        }
        let px = (x as f32 * s).round() as i32;
        let py = (y as f32 * s).round() as i32;
        let p_max_w = max_w.map(|mw| (mw as f32 * s).round() as i32);
        let p_center_x = center_x.map(|cx| cx * s);
        with_wide(text, |wtext| {
            SelectObject(self.dc, font as _);
            let mut sz: SIZE = std::mem::zeroed();
            GetTextExtentPoint32W(self.dc, wtext.as_ptr(), wtext.len() as i32, &mut sz);

            let max_allowed = match p_max_w {
                Some(mw) => mw.min(self.buf_w - 2).max(1),
                None => self.buf_w - 2,
            };
            let clipped = p_max_w.is_some() && sz.cx > max_allowed;
            let draw_w = sz.cx.min(max_allowed).max(1);
            let draw_h = sz.cy.min(self.buf_h - 2).max(1);

            let dst_x = match p_center_x {
                Some(cx) => (cx - draw_w as f32 * 0.5).round() as i32,
                None => px,
            };

            // Fast visibility cull before touching GDI or scratch buffer
            let sy0 = (-py).max(0);
            let sy1 = (ph - py).min(draw_h);
            let sx0 = (-dst_x).max(0);
            let sx1 = (pw - dst_x).min(draw_w);
            if sy0 >= sy1 || sx0 >= sx1 {
                return;
            }

            // Clear only the exact scratch box we need
            let scratch = std::slice::from_raw_parts_mut(
                self.bits,
                (self.buf_w * self.buf_h * 4) as usize,
            );
            let clear_h = (draw_h + 2).min(self.buf_h);
            let clear_span = ((draw_w + 2).min(self.buf_w) * 4) as usize;
            for ry in 0..clear_h {
                let off = (ry * self.buf_w * 4) as usize;
                scratch[off..off + clear_span].fill(0);
            }

            let mut rc = RECT {
                left: 0,
                top: 0,
                right: if clipped { draw_w } else { draw_w + 1 },
                bottom: draw_h + 1,
            };
            let flags = DT_LEFT
                | DT_TOP
                | DT_SINGLELINE
                | DT_NOPREFIX
                | if clipped { DT_END_ELLIPSIS } else { 0 };
            DrawTextW(
                self.dc,
                wtext.as_ptr(),
                wtext.len() as i32,
                &mut rc,
                flags,
            );

            let cr = color_rgba[0] as u32;
            let cg = color_rgba[1] as u32;
            let cb = color_rgba[2] as u32;
            let ca = color_rgba[3] as u32;

            for sy in sy0..sy1 {
                let dy = py + sy;
                let src_row = (sy * self.buf_w * 4) as usize;
                let dst_row = (dy * pw * 4) as usize;
                for sx in sx0..sx1 {
                    let si = src_row + (sx * 4) as usize;
                    let raw_cov = scratch[si + 1];
                    if raw_cov == 0 {
                        continue;
                    }
                    let cov = self.gamma_lut[raw_cov as usize] as u32;
                    let a = (cov * ca + 127) / 255;
                    if a == 0 {
                        continue;
                    }
                    let di = dst_row + ((dst_x + sx) * 4) as usize;
                    blend_premul_pixel(
                        dst,
                        di,
                        ((cb * a + 127) / 255) as u8,
                        ((cg * a + 127) / 255) as u8,
                        ((cr * a + 127) / 255) as u8,
                        a as u8,
                    );
                }
            }
        });
    }

    /// Draws crisp anti-aliased Segoe UI text into `dst` (premultiplied BGRA canvas `cw x ch`).
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn draw(
        &self,
        dst: &mut [u8],
        cw: i32,
        ch: i32,
        font: HFONT,
        text: &str,
        x: i32,
        y: i32,
        color_rgba: [u8; 4],
    ) {
        self.draw_impl(dst, cw, ch, font, text, x, y, color_rgba, None, None);
    }

    /// Draws centered text in a single UTF-16 encode + measure pass.
    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_centered(
        &self,
        dst: &mut [u8],
        cw: i32,
        ch: i32,
        font: HFONT,
        text: &str,
        cx: f32,
        y: i32,
        color_rgba: [u8; 4],
    ) {
        self.draw_impl(dst, cw, ch, font, text, 0, y, color_rgba, None, Some(cx));
    }

    /// Draws text clipped with ellipsis (`...`) if wider than `max_w`.
    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_clipped(
        &self,
        dst: &mut [u8],
        cw: i32,
        ch: i32,
        font: HFONT,
        text: &str,
        x: i32,
        y: i32,
        max_w: i32,
        color_rgba: [u8; 4],
    ) {
        self.draw_impl(dst, cw, ch, font, text, x, y, color_rgba, Some(max_w), None);
    }

    /// Draws centered text clipped with ellipsis (`...`) if wider than `max_w`.
    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_centered_clipped(
        &self,
        dst: &mut [u8],
        cw: i32,
        ch: i32,
        font: HFONT,
        text: &str,
        cx: f32,
        y: i32,
        max_w: i32,
        color_rgba: [u8; 4],
    ) {
        self.draw_impl(
            dst,
            cw,
            ch,
            font,
            text,
            0,
            y,
            color_rgba,
            Some(max_w),
            Some(cx),
        );
    }
}

impl Drop for TextPainter {
    fn drop(&mut self) {
        unsafe {
            // Restore stock GDI objects BEFORE deleting custom objects so DeleteObject succeeds.
            if !self.dc.is_null() {
                if !self.old_font.is_null() {
                    SelectObject(self.dc, self.old_font);
                }
                if !self.old_bmp.is_null() {
                    SelectObject(self.dc, self.old_bmp);
                }
            }
            DeleteObject(self.font_speed_40 as _);
            DeleteObject(self.font_hero_26 as _);
            DeleteObject(self.font_stat_18 as _);
            DeleteObject(self.font_bold_13 as _);
            DeleteObject(self.font_semi_12 as _);
            DeleteObject(self.font_reg_11 as _);
            DeleteObject(self.font_small_10 as _);
            if !self.bmp.is_null() {
                DeleteObject(self.bmp as _);
            }
            if !self.dc.is_null() {
                DeleteDC(self.dc);
            }
        }
    }
}

// ---------------------------------------------------------------- Low-level Premultiplied Primitives

#[inline(always)]
fn clamp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

#[inline(always)]
fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = clamp01((x - a) / (b - a));
    t * t * (3.0 - 2.0 * t)
}

#[inline(always)]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline(always)]
fn sd_rbox(dx: f32, dy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let rr = r.min(hw).min(hh);
    let qx = dx.abs() - hw + rr;
    let qy = dy.abs() - hh + rr;
    if qx > 0.0 && qy > 0.0 {
        (qx * qx + qy * qy).sqrt() - rr
    } else {
        qx.max(qy) - rr
    }
}

#[inline(always)]
fn blend_premul_pixel(dst: &mut [u8], idx: usize, sb: u8, sg: u8, sr: u8, sa: u8) {
    if sa == 0 {
        return;
    }
    if sa == 255 {
        dst[idx] = sb;
        dst[idx + 1] = sg;
        dst[idx + 2] = sr;
        dst[idx + 3] = 255;
        return;
    }
    let inv = 255u32 - sa as u32;
    let a = (sa as u32 + (dst[idx + 3] as u32 * inv + 127) / 255).min(255);
    let b = (sb as u32 + (dst[idx] as u32 * inv + 127) / 255).min(a);
    let g = (sg as u32 + (dst[idx + 1] as u32 * inv + 127) / 255).min(a);
    let r = (sr as u32 + (dst[idx + 2] as u32 * inv + 127) / 255).min(a);
    dst[idx] = b as u8;
    dst[idx + 1] = g as u8;
    dst[idx + 2] = r as u8;
    dst[idx + 3] = a as u8;
}

/// Draws an anti-aliased rounded rectangle outline (stroke) with straight RGBA `[r, g, b, a]`.
#[allow(clippy::too_many_arguments)]
fn stroke_rrect(
    dst: &mut [u8],
    cw: i32,
    ch: i32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    thickness: f32,
    rgba: [u8; 4],
) {
    if w <= 0.0 || h <= 0.0 || thickness <= 0.0 || rgba[3] == 0 {
        return;
    }
    let s = render_scale();
    let pw = scale_px(cw);
    let ph = scale_px(ch);
    if pw <= 0 || ph <= 0 || dst.len() < (pw * ph * 4) as usize {
        return;
    }
    let x = x * s;
    let y = y * s;
    let w = w * s;
    let h = h * s;
    let radius = radius * s;
    let half_t = (thickness * s * 0.5).max(0.45);
    let x0 = (x.floor() as i32 - 2).max(0);
    let y0 = (y.floor() as i32 - 2).max(0);
    let x1 = ((x + w).ceil() as i32 + 2).min(pw - 1);
    let y1 = ((y + h).ceil() as i32 + 2).min(ph - 1);
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let hw = w * 0.5;
    let hh = h * 0.5;
    let fa = rgba[3] as f32 / 255.0;
    for py in y0..=y1 {
        let row = (py * pw * 4) as usize;
        let dy = (py as f32 + 0.5) - cy;
        for px in x0..=x1 {
            let d = sd_rbox((px as f32 + 0.5) - cx, dy, hw, hh, radius).abs() - half_t;
            if d >= 0.85 {
                continue;
            }
            let cov = (0.5 - d).clamp(0.0, 1.0) * fa;
            if cov > 0.002 {
                let idx = row + (px * 4) as usize;
                let au = (cov * 255.0 + 0.5).min(255.0) as u8;
                let sb = ((rgba[2] as f32 * cov) + 0.5).min(au as f32) as u8;
                let sg = ((rgba[1] as f32 * cov) + 0.5).min(au as f32) as u8;
                let sr = ((rgba[0] as f32 * cov) + 0.5).min(au as f32) as u8;
                blend_premul_pixel(dst, idx, sb, sg, sr, au);
            }
        }
    }
}

/// Draws a full 360-degree anti-aliased ring outline.
#[allow(clippy::too_many_arguments)]
fn draw_ring(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, r: f32, thickness: f32, rgba: [u8; 4]) {
    draw_arc(dst, cw, ch, cx, cy, r, thickness, 0.0, 2.0 * PI, rgba);
}

/// Draws an anti-aliased rounded rectangle filled with straight RGBA `[r, g, b, a]`.
fn fill_rrect(
    dst: &mut [u8],
    cw: i32,
    ch: i32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    rgba: [u8; 4],
) {
    if w <= 0.0 || h <= 0.0 || rgba[3] == 0 {
        return;
    }
    let s = render_scale();
    let pw = scale_px(cw);
    let ph = scale_px(ch);
    if pw <= 0 || ph <= 0 || dst.len() < (pw * ph * 4) as usize {
        return;
    }
    let x = x * s;
    let y = y * s;
    let w = w * s;
    let h = h * s;
    let radius = radius * s;
    let x0 = (x.floor() as i32 - 1).max(0);
    let y0 = (y.floor() as i32 - 1).max(0);
    let x1 = ((x + w).ceil() as i32 + 1).min(pw - 1);
    let y1 = ((y + h).ceil() as i32 + 1).min(ph - 1);
    if x0 > x1 || y0 > y1 {
        return;
    }
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let hw = w * 0.5;
    let hh = h * 0.5;
    let fa = rgba[3] as f32 / 255.0;

    // Precompute constant interior premultiplied color (used for all fully covered pixels d <= -0.85)
    let au_full = rgba[3];
    let sb_full = ((rgba[2] as f32 * fa) + 0.5).min(au_full as f32) as u8;
    let sg_full = ((rgba[1] as f32 * fa) + 0.5).min(au_full as f32) as u8;
    let sr_full = ((rgba[0] as f32 * fa) + 0.5).min(au_full as f32) as u8;

    for py in y0..=y1 {
        let row = (py * pw * 4) as usize;
        let yf = py as f32 + 0.5;
        let dy = yf - cy;
        for px in x0..=x1 {
            let xf = px as f32 + 0.5;
            let d = sd_rbox(xf - cx, dy, hw, hh, radius);
            if d >= 0.85 {
                continue;
            }
            let idx = row + (px * 4) as usize;
            if d <= -0.85 {
                blend_premul_pixel(dst, idx, sb_full, sg_full, sr_full, au_full);
                continue;
            }
            let cov = smoothstep(0.85, -0.85, d);
            let a = fa * cov;
            if a <= 0.002 {
                continue;
            }
            let au = (a * 255.0 + 0.5) as u8;
            let sb = ((rgba[2] as f32 * a) + 0.5).min(au as f32) as u8;
            let sg = ((rgba[1] as f32 * a) + 0.5).min(au as f32) as u8;
            let sr = ((rgba[0] as f32 * a) + 0.5).min(au as f32) as u8;
            blend_premul_pixel(dst, idx, sb, sg, sr, au);
        }
    }
}

static GLASS_THEME_PACKED: AtomicU32 = AtomicU32::new(0);

/// Sets the global Liquid-Glass theme (`0=Obsidian`, `1=Midnight`, `2=Emerald`,
/// `3=Frosted Graphite`, `4=Windows Accent`) and invalidates cached glass panels on change.
pub fn set_glass_theme(theme: u8, accent_rgb: [u8; 3]) {
    let packed = ((theme.min(4) as u32) << 24)
        | ((accent_rgb[0] as u32) << 16)
        | ((accent_rgb[1] as u32) << 8)
        | (accent_rgb[2] as u32);
    let prev = GLASS_THEME_PACKED.swap(packed, Ordering::Relaxed);
    if prev != packed {
        DOCK_GLASS_CACHE.with(|c| *c.borrow_mut() = None);
        clear_popup_glass_cache();
        clear_osd_glass_cache();
        clear_media_glass_cache();
    }
}

fn current_glass_theme() -> (u8, [u8; 3], u32) {
    let p = GLASS_THEME_PACKED.load(Ordering::Relaxed);
    (
        ((p >> 24) & 0xFF) as u8,
        [((p >> 16) & 0xFF) as u8, ((p >> 8) & 0xFF) as u8, (p & 0xFF) as u8],
        p,
    )
}

type GlassCacheKey = (i32, i32, u32, u32, u32, u32, u32, u32, u32, u32);

struct GlassPanelCache {
    key: GlassCacheKey,
    buf: Vec<u8>,
}

thread_local! {
    /// Cached static Liquid-Glass dock pill (~250 KB) so 60 FPS frames just memcpy instead of
    /// recomputing ~50,000 SDF/shadow/rim pixels every 16ms!
    static DOCK_GLASS_CACHE: RefCell<Option<GlassPanelCache>> = const { RefCell::new(None) };
    /// Single reusable popup glass cache (0 bytes at idle startup; populated only when a popup opens).
    static POPUP_GLASS_CACHE: RefCell<Option<GlassPanelCache>> = const { RefCell::new(None) };
    /// Tiny on-demand OSD pill glass cache (< 55 KB while visible; freed immediately when OSD hides -> 0 B idle!).
    static OSD_GLASS_CACHE: RefCell<Option<GlassPanelCache>> = const { RefCell::new(None) };
    /// On-demand Floating Media Pill glass cache (0 B when nothing is playing; freed immediately on hide!).
    static MEDIA_GLASS_CACHE: RefCell<Option<GlassPanelCache>> = const { RefCell::new(None) };
}

/// Releases the shared cached popup glass background when all popups are closed to keep idle RAM ~3 MB.
pub fn clear_popup_glass_cache() {
    POPUP_GLASS_CACHE.with(|c| {
        *c.borrow_mut() = None;
    });
}

/// Releases the cached OSD pill glass backdrop as soon as the OSD hides (0 bytes idle RAM).
pub fn clear_osd_glass_cache() {
    OSD_GLASS_CACHE.with(|c| {
        *c.borrow_mut() = None;
    });
}

/// Releases the cached Floating Media Pill glass backdrop when hidden (0 bytes idle RAM).
pub fn clear_media_glass_cache() {
    MEDIA_GLASS_CACHE.with(|c| {
        *c.borrow_mut() = None;
    });
}

fn blit_cached_liquid_glass_panel(
    cache_slot: &'static std::thread::LocalKey<RefCell<Option<GlassPanelCache>>>,
    dst: &mut [u8],
    cw: i32,
    ch: i32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    surface_alpha: f32,
) {
    let s = render_scale();
    let pw = scale_px(cw);
    let ph = scale_px(ch);
    let need = (pw.max(0) as usize) * (ph.max(0) as usize) * 4;
    if need == 0 || dst.len() < need {
        return;
    }
    let (_, _, theme_packed) = current_glass_theme();
    let key: GlassCacheKey = (
        pw,
        ph,
        x.to_bits(),
        y.to_bits(),
        w.to_bits(),
        h.to_bits(),
        radius.to_bits(),
        surface_alpha.to_bits(),
        s.to_bits(),
        theme_packed,
    );
    cache_slot.with(|cell| {
        let mut slot = cell.borrow_mut();
        let hit = matches!(slot.as_ref(), Some(c) if c.key == key && c.buf.len() == need);
        if !hit {
            let mut buf = match slot.take() {
                Some(mut old) => {
                    old.buf.clear();
                    old.buf.resize(need, 0);
                    old.buf
                }
                None => vec![0u8; need],
            };
            draw_liquid_glass_panel(
                &mut buf,
                pw,
                ph,
                x * s,
                y * s,
                w * s,
                h * s,
                radius * s,
                surface_alpha,
                s,
            );
            *slot = Some(GlassPanelCache { key, buf });
        }
        if let Some(c) = slot.as_ref() {
            dst[..need].copy_from_slice(&c.buf);
        }
    });
}

/// Draws a Lucent-style Liquid Glass pill container (semi-transparent dark glass surface over
/// native Windows 11 GPU Acrylic + 135° prismatic specular rim + crisp top inner lip + soft shadow).
#[allow(clippy::too_many_arguments)]
fn draw_liquid_glass_panel(
    dst: &mut [u8],
    cw: i32,
    ch: i32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    surface_alpha: f32,
    scale: f32,
) {
    let pad_x = (12.0 * scale).ceil() as i32;
    let pad_top = (6.0 * scale).ceil() as i32;
    let pad_bot = (12.0 * scale).ceil() as i32;
    let x0 = (x as i32 - pad_x).max(0);
    let y0 = (y as i32 - pad_top).max(0);
    let x1 = ((x + w) as i32 + pad_x).min(cw - 1);
    let y1 = ((y + h) as i32 + pad_bot).min(ch - 1);
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let hw = w * 0.5;
    let hh = h * 0.5;
    let inv_w = 1.0 / w.max(1.0);
    let inv_h = 1.0 / h.max(1.0);
    let sh_off = 3.5 * scale;
    let sh_max = 10.0 * scale;
    let lip_h = 2.2 * scale;
    let rim_hi = 1.9 * scale;
    let rim_lo = 0.4 * scale;

    let (theme_id, acc_rgb, _) = current_glass_theme();
    let (top_rgb, bot_rgb, rim_mid, rim_end) = match theme_id {
        1 => (
            // Midnight Blue
            [22.0f32, 36.0, 62.0],
            [11.0f32, 18.0, 34.0],
            [120.0f32, 200.0, 255.0],
            [168.0f32, 224.0, 255.0],
        ),
        2 => (
            // Emerald Slate
            [19.0f32, 44.0, 40.0],
            [10.0f32, 23.0, 21.0],
            [112.0f32, 240.0, 198.0],
            [188.0f32, 252.0, 222.0],
        ),
        3 => (
            // Frosted Graphite (lighter frosted silver-slate; preserves crisp light-text contrast)
            [64.0f32, 70.0, 82.0],
            [40.0f32, 45.0, 54.0],
            [215.0f32, 230.0, 255.0],
            [255.0f32, 244.0, 220.0],
        ),
        4 => {
            // Windows DWM Accent Tint
            let ar = acc_rgb[0] as f32;
            let ag = acc_rgb[1] as f32;
            let ab = acc_rgb[2] as f32;
            (
                [lerp(30.0, ar, 0.28), lerp(32.0, ag, 0.28), lerp(38.0, ab, 0.28)],
                [lerp(16.0, ar, 0.19), lerp(18.0, ag, 0.19), lerp(22.0, ab, 0.19)],
                [lerp(180.0, ar, 0.55), lerp(200.0, ag, 0.55), lerp(220.0, ab, 0.55)],
                [lerp(220.0, ar, 0.45), lerp(225.0, ag, 0.45), lerp(235.0, ab, 0.45)],
            )
        }
        _ => (
            // Obsidian Dark (default)
            [34.0f32, 36.0, 44.0],
            [18.0f32, 19.0, 24.0],
            [155.0f32, 215.0, 255.0],
            [255.0f32, 215.0, 155.0],
        ),
    };

    for py in y0..=y1 {
        let row = (py * cw * 4) as usize;
        let yf = py as f32 + 0.5;
        let dy = yf - cy;
        let dy_sh = dy - sh_off;
        let vt = clamp01((yf - y) * inv_h);
        let base_r = lerp(top_rgb[0], bot_rgb[0], vt);
        let base_g = lerp(top_rgb[1], bot_rgb[1], vt);
        let base_b = lerp(top_rgb[2], bot_rgb[2], vt);
        let top_gloss = smoothstep(0.42, 0.0, vt) * 0.09;
        let gloss_r = lerp(base_r, 255.0, top_gloss);
        let gloss_g = lerp(base_g, 255.0, top_gloss);
        let gloss_b = lerp(base_b, 255.0, top_gloss);
        let lip_row = if yf - y < lip_h {
            smoothstep(lip_h, 0.8 * scale, yf - y) * 0.18
        } else {
            0.0
        };

        for px in x0..=x1 {
            let xf = px as f32 + 0.5;
            let dx = xf - cx;
            let d = sd_rbox(dx, dy, hw, hh, radius);

            // 1. Soft dark ambient elevation shadow underneath the floating pill
            if d > 0.0 {
                let sd_sh = sd_rbox(dx, dy_sh, hw - scale, hh - scale, radius);
                if sd_sh < sh_max && sd_sh > -2.0 * scale {
                    let sh_a = smoothstep(sh_max, -1.5 * scale, sd_sh) * 0.36;
                    if sh_a > 0.002 {
                        let idx = row + (px * 4) as usize;
                        blend_premul_pixel(dst, idx, 0, 0, 0, (sh_a * 255.0) as u8);
                    }
                }
            }

            if d >= 0.9 {
                continue;
            }
            let cov = smoothstep(0.9, -0.9, d);

            let mut r = gloss_r;
            let mut g = gloss_g;
            let mut b = gloss_b;
            let mut a = surface_alpha;

            // Lucent's iconic 1px 135° Liquid Glass Specular Rim (`lb-glass-rim`!)
            let rim = smoothstep(rim_hi, rim_lo, -d) * smoothstep(-0.3, 0.5, -d);
            if rim > 0.01 {
                let diag = clamp01(((xf - x) * inv_w) * 0.65 + vt * 0.35);
                // Bright crisp white top-left -> cool aqua cyan -> warm gold chroma bottom-right
                let (rr, rg, rb, ra) = if diag < 0.45 {
                    let t = diag / 0.45;
                    (255.0, 255.0, 255.0, lerp(0.52, 0.14, t))
                } else {
                    let t = (diag - 0.45) / 0.55;
                    (
                        lerp(rim_mid[0], rim_end[0], t),
                        lerp(rim_mid[1], rim_end[1], t),
                        lerp(rim_mid[2], rim_end[2], t),
                        lerp(0.24, 0.30, t),
                    )
                };
                let rim_w = rim * ra;
                r = lerp(r, rr, rim_w);
                g = lerp(g, rg, rim_w);
                b = lerp(b, rb, rim_w);
                a = (a + rim_w * 0.55).min(0.95);
            }

            // Crisp 1px top inner specular lip
            if lip_row > 0.0 && -d > 0.4 {
                r = lerp(r, 255.0, lip_row);
                g = lerp(g, 255.0, lip_row);
                b = lerp(b, 255.0, lip_row);
            }

            let fa = clamp01(a * cov);
            let idx = row + (px * 4) as usize;
            let au = (fa * 255.0 + 0.5) as u8;
            let sb = ((b * fa) + 0.5).min(au as f32) as u8;
            let sg = ((g * fa) + 0.5).min(au as f32) as u8;
            let sr = ((r * fa) + 0.5).min(au as f32) as u8;
            blend_premul_pixel(dst, idx, sb, sg, sr, au);
        }
    }
}

/// Draws a Lucent inset widget glass card (`lb-card`, radius 15px, subtle top specular lip).
fn draw_widget_card(
    dst: &mut [u8],
    cw: i32,
    ch: i32,
    r: [f32; 4],
    hovered: bool,
    active_accent: bool,
) {
    let bg = if active_accent {
        [10, 132, 255, 76]
    } else if hovered {
        [255, 255, 255, 34]
    } else {
        [255, 255, 255, 19]
    };
    fill_rrect(dst, cw, ch, r[0], r[1], r[2], r[3], 14.0, bg);

    // Subtle 1px inset top glass catchlight
    fill_rrect(dst, cw, ch, r[0] + 10.0, r[1], (r[2] - 20.0).max(0.0), 1.0, 0.5, [255, 255, 255, 32]);
}

/// High-quality bilinearly scaled 32-bit premultiplied BGRA icon blitter.
fn blit_icon_scaled(
    dst: &mut [u8],
    cw: i32,
    ch: i32,
    icon: &IconRgba,
    dst_x: f32,
    dst_y: f32,
    dst_size: f32,
) {
    if icon.w <= 0
        || icon.h <= 0
        || dst_size <= 0.0
        || icon.bgra.len() < (icon.w * icon.h * 4) as usize
    {
        return;
    }
    let s = render_scale();
    let pw = scale_px(cw);
    let ph = scale_px(ch);
    if pw <= 0 || ph <= 0 || dst.len() < (pw * ph * 4) as usize {
        return;
    }
    let dst_x = dst_x * s;
    let dst_y = dst_y * s;
    let dst_size = dst_size * s;
    let x0 = (dst_x.floor() as i32).max(0);
    let y0 = (dst_y.floor() as i32).max(0);
    let x1 = ((dst_x + dst_size).ceil() as i32).min(pw - 1);
    let y1 = ((dst_y + dst_size).ceil() as i32).min(ph - 1);
    if x0 > x1 || y0 > y1 {
        return;
    }
    let sw = icon.w as f32;
    let sh = icon.h as f32;
    let inv_scale_x = sw / dst_size;
    let inv_scale_y = sh / dst_size;
    let max_u = (sw - 1.001).max(0.0);
    let max_v = (sh - 1.001).max(0.0);
    let max_sx = icon.w - 1;
    let max_sy = icon.h - 1;
    let src = icon.bgra.as_slice();

    for py in y0..=y1 {
        let v = (py as f32 + 0.5 - dst_y) * inv_scale_y - 0.5;
        if v < -0.5 || v > sh - 0.5 {
            continue;
        }
        let vc = v.clamp(0.0, max_v);
        let sy0 = vc as i32;
        let sy1 = (sy0 + 1).min(max_sy);
        let fy = vc - sy0 as f32;
        let om_fy = 1.0 - fy;
        let dst_row = (py * pw * 4) as usize;
        let src_row0 = (sy0 * icon.w * 4) as usize;
        let src_row1 = (sy1 * icon.w * 4) as usize;

        for px in x0..=x1 {
            let u = (px as f32 + 0.5 - dst_x) * inv_scale_x - 0.5;
            if u < -0.5 || u > sw - 0.5 {
                continue;
            }
            let uc = u.clamp(0.0, max_u);
            let sx0 = uc as i32;
            let sx1 = (sx0 + 1).min(max_sx);

            let i00 = src_row0 + (sx0 * 4) as usize;
            let i10 = src_row0 + (sx1 * 4) as usize;
            let i01 = src_row1 + (sx0 * 4) as usize;
            let i11 = src_row1 + (sx1 * 4) as usize;

            let a00 = src[i00 + 3];
            let a10 = src[i10 + 3];
            let a01 = src[i01 + 3];
            let a11 = src[i11 + 3];
            if (a00 | a10 | a01 | a11) == 0 {
                continue;
            }

            let fx = uc - sx0 as f32;
            let om_fx = 1.0 - fx;
            let w00 = om_fx * om_fy;
            let w10 = fx * om_fy;
            let w01 = om_fx * fy;
            let w11 = fx * fy;

            let a = a00 as f32 * w00 + a10 as f32 * w10 + a01 as f32 * w01 + a11 as f32 * w11;
            if a < 1.0 {
                continue;
            }
            let b = src[i00] as f32 * w00
                + src[i10] as f32 * w10
                + src[i01] as f32 * w01
                + src[i11] as f32 * w11;
            let g = src[i00 + 1] as f32 * w00
                + src[i10 + 1] as f32 * w10
                + src[i01 + 1] as f32 * w01
                + src[i11 + 1] as f32 * w11;
            let r = src[i00 + 2] as f32 * w00
                + src[i10 + 2] as f32 * w10
                + src[i01 + 2] as f32 * w01
                + src[i11 + 2] as f32 * w11;

            let au = (a + 0.5).clamp(0.0, 255.0) as u8;
            let au_f = au as f32;
            blend_premul_pixel(
                dst,
                dst_row + (px * 4) as usize,
                (b + 0.5).clamp(0.0, au_f) as u8,
                (g + 0.5).clamp(0.0, au_f) as u8,
                (r + 0.5).clamp(0.0, au_f) as u8,
                au,
            );
        }
    }
}

fn draw_separator(dst: &mut [u8], cw: i32, ch: i32, x: i32, y0: i32, y1: i32) {
    let s = render_scale();
    let pw = scale_px(cw);
    let ph = scale_px(ch);
    if pw <= 0 || ph <= 0 || dst.len() < (pw * ph * 4) as usize {
        return;
    }
    let px = (x as f32 * s).round() as i32;
    let py0 = ((y0 as f32 * s).round() as i32).max(0);
    let py1 = ((y1 as f32 * s).round() as i32).min(ph);
    let w = (s.round() as i32).max(1);
    for y in py0..py1 {
        let row = (y * pw * 4) as usize;
        for dx in 0..w {
            let xx = px + dx;
            if xx >= 0 && xx < pw {
                blend_premul_pixel(dst, row + (xx * 4) as usize, 38, 38, 38, 38);
            }
        }
    }
}

fn draw_start_grid_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, active: bool) {
    let col = if active {
        [96, 178, 255, 255]
    } else {
        [242, 244, 250, 235]
    };
    let s = 6.2f32;
    let gap = 2.2f32;
    let x0 = cx - s - gap * 0.5;
    let x1 = cx + gap * 0.5;
    let y0 = cy - s - gap * 0.5;
    let y1 = cy + gap * 0.5;
    fill_rrect(dst, cw, ch, x0, y0, s, s, 1.8, col);
    fill_rrect(dst, cw, ch, x1, y0, s, s, 1.8, col);
    fill_rrect(dst, cw, ch, x0, y1, s, s, 1.8, col);
    fill_rrect(dst, cw, ch, x1, y1, s, s, 1.8, col);
}

fn draw_segment(
    dst: &mut [u8],
    cw: i32,
    ch: i32,
    ax: f32,
    ay: f32,
    bx: f32,
    by: f32,
    radius: f32,
    rgba: [u8; 4],
) {
    if rgba[3] == 0 {
        return;
    }
    let s = render_scale();
    let pw = scale_px(cw);
    let ph = scale_px(ch);
    if pw <= 0 || ph <= 0 || dst.len() < (pw * ph * 4) as usize {
        return;
    }
    let ax = ax * s;
    let ay = ay * s;
    let bx = bx * s;
    let by = by * s;
    let radius = radius * s;
    let min_x = (ax.min(bx) - radius - 1.5).floor() as i32;
    let max_x = (ax.max(bx) + radius + 1.5).ceil() as i32;
    let min_y = (ay.min(by) - radius - 1.5).floor() as i32;
    let max_y = (ay.max(by) + radius + 1.5).ceil() as i32;
    let vx = bx - ax;
    let vy = by - ay;
    let inv_len2 = 1.0 / (vx * vx + vy * vy).max(0.0001);
    let max_r = radius + 0.9;
    let max_r2 = max_r * max_r;
    let fa = rgba[3] as f32 / 255.0;

    for py in min_y.max(0)..=max_y.min(ph - 1) {
        let row = (py * pw * 4) as usize;
        let yf = py as f32 + 0.5;
        let py_ay = yf - ay;
        for px in min_x.max(0)..=max_x.min(pw - 1) {
            let xf = px as f32 + 0.5;
            let t = (((xf - ax) * vx + py_ay * vy) * inv_len2).clamp(0.0, 1.0);
            let dx = xf - (ax + vx * t);
            let dy = yf - (ay + vy * t);
            let dist2 = dx * dx + dy * dy;
            if dist2 >= max_r2 {
                continue;
            }
            let d = dist2.sqrt() - radius;
            let cov = smoothstep(0.9, -0.9, d);
            let a = fa * cov;
            if a <= 0.003 {
                continue;
            }
            let au = (a * 255.0 + 0.5) as u8;
            blend_premul_pixel(
                dst,
                row + (px * 4) as usize,
                ((rgba[2] as f32 * a) + 0.5).min(au as f32) as u8,
                ((rgba[1] as f32 * a) + 0.5).min(au as f32) as u8,
                ((rgba[0] as f32 * a) + 0.5).min(au as f32) as u8,
                au,
            );
        }
    }
}

/// Crisp anti-aliased electric lightning bolt symbol (`⚡`) for laptop charging indicator.
fn draw_bolt_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    // Classic 3-segment zigzag electric bolt: top-right -> mid-left -> mid-right -> bottom-left
    draw_segment(dst, cw, ch, cx + 1.3, cy - 4.8, cx - 2.0, cy + 0.1, 0.85, col);
    draw_segment(dst, cw, ch, cx - 2.0, cy + 0.1, cx + 1.8, cy + 0.1, 0.85, col);
    draw_segment(dst, cw, ch, cx + 1.8, cy + 0.1, cx - 1.3, cy + 4.8, 0.85, col);
}

/// Crisp anti-aliased speaker icon; draws bold red `×` when muted so it's unmistakable from low volume.
fn draw_speaker_icon(
    dst: &mut [u8],
    cw: i32,
    ch: i32,
    x: f32,
    cy: f32,
    muted: bool,
    col: [u8; 4],
) {
    // Speaker body (small rectangle on left)
    fill_rrect(dst, cw, ch, x, cy - 2.2, 3.2, 4.4, 0.8, col);
    // Speaker flared cone (vertical tapered strokes)
    for step in 0..4 {
        let sx = x + 3.0 + step as f32 * 0.9;
        let half_h = 2.2 + step as f32 * 0.85;
        draw_segment(dst, cw, ch, sx, cy - half_h, sx, cy + half_h, 0.65, col);
    }

    if muted {
        // Bold unmistakable red `×` beside speaker cone
        let xc = x + 10.6;
        let red = [255, 82, 74, 255];
        draw_segment(dst, cw, ch, xc - 2.6, cy - 2.6, xc + 2.6, cy + 2.6, 0.9, red);
        draw_segment(dst, cw, ch, xc + 2.6, cy - 2.6, xc - 2.6, cy + 2.6, 0.9, red);
    }
}

/// Crisp anti-aliased Push-Pin symbol:
/// - `pinned == true` (Green / Never Hide): straight vertical pin locked into the dock
/// - `pinned == false` (Yellow / Auto-Hide): tilted unpinned pin
fn draw_pin_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, pinned: bool, col: [u8; 4]) {
    if pinned {
        // Straight locked push-pin
        draw_segment(dst, cw, ch, cx - 3.0, cy - 4.0, cx + 3.0, cy - 4.0, 0.9, col);
        draw_segment(dst, cw, ch, cx - 2.2, cy - 3.4, cx - 2.2, cy - 0.6, 0.85, col);
        draw_segment(dst, cw, ch, cx + 2.2, cy - 3.4, cx + 2.2, cy - 0.6, 0.85, col);
        draw_segment(dst, cw, ch, cx - 4.0, cy - 0.2, cx + 4.0, cy - 0.2, 0.9, col);
        draw_segment(dst, cw, ch, cx, cy + 0.4, cx, cy + 4.4, 0.85, col);
    } else {
        // Tilted (~38 deg) unpinned push-pin (floating / auto-hide!)
        let a = 0.66f32;
        let ca = a.cos();
        let sa = a.sin();
        let rot = |lx: f32, ly: f32| -> (f32, f32) { (cx + lx * ca - ly * sa, cy + lx * sa + ly * ca) };
        let (x0, y0) = rot(-2.8, -3.8);
        let (x1, y1) = rot(2.8, -3.8);
        draw_segment(dst, cw, ch, x0, y0, x1, y1, 0.85, col);
        let (x2, y2) = rot(-2.0, -3.2);
        let (x3, y3) = rot(-2.0, -0.5);
        draw_segment(dst, cw, ch, x2, y2, x3, y3, 0.8, col);
        let (x4, y4) = rot(2.0, -3.2);
        let (x5, y5) = rot(2.0, -0.5);
        draw_segment(dst, cw, ch, x4, y4, x5, y5, 0.8, col);
        let (x6, y6) = rot(-3.6, -0.2);
        let (x7, y7) = rot(3.6, -0.2);
        draw_segment(dst, cw, ch, x6, y6, x7, y7, 0.85, col);
        let (x8, y8) = rot(0.0, 0.3);
        let (x9, y9) = rot(0.0, 4.3);
        draw_segment(dst, cw, ch, x8, y8, x9, y9, 0.8, col);
    }
}

fn status_color(pct: u32) -> [u8; 4] {
    if pct >= 85 {
        [255, 69, 58, 255] // Lucent red #ff453a
    } else if pct >= 60 {
        [255, 179, 64, 255] // Lucent amber #ffb340
    } else {
        [48, 209, 88, 255] // Lucent green #30d158
    }
}

/// Renders the entire Liquid Glass Floating Dock into `dst` (`metrics.canvas_w x metrics.canvas_h`).
#[allow(clippy::too_many_arguments)]
pub unsafe fn render_dock(
    dst: &mut [u8],
    metrics: &DockMetrics,
    items: &[DockItem],
    icons: &mut IconCache,
    scales: &[f32],
    sys: &SysSnapshot,
    hover: DockHit,
    auto_hide_dock: bool,
    show_pin_tab: bool,
    launcher_open: bool,
    tray_open: bool,
    power_open: bool,
    control_open: bool,
    calendar_open: bool,
    ai_open: bool,
    usage_open: bool,
    focus_mmss: Option<&str>,
    winlist_open: bool,
    ole_drag_hover: Option<(usize, f32)>,
    ai_lowest_pct: Option<u32>,
    ai_tooltip: Option<&str>,
    audio_ind: &DockAudioIndicators,
    text: &TextPainter,
) {
    let cw = metrics.canvas_w;
    let ch = metrics.canvas_h;

    // 1. Cached Liquid Glass floating pill (zero SDF/sqrt cost on 60 FPS animation frames;
    //    100% bit-exact copy_from_slice of the pre-rendered smooth anti-aliased glass panel!)
    blit_cached_liquid_glass_panel(
        &DOCK_GLASS_CACHE,
        dst,
        cw,
        ch,
        metrics.pill_x as f32,
        metrics.pill_y as f32,
        metrics.pill_w as f32,
        metrics.pill_h as f32,
        PILL_RADIUS,
        0.84,
    );

    let sep_y0 = metrics.pill_y + 13;
    let sep_y1 = metrics.pill_y + metrics.pill_h - 13;

    // 2. Left: Start / Quick Search glass button
    draw_widget_card(
        dst,
        cw,
        ch,
        metrics.start_rect,
        hover == DockHit::StartBtn,
        launcher_open,
    );
    draw_start_grid_icon(
        dst,
        cw,
        ch,
        metrics.start_rect[0] + metrics.start_rect[2] * 0.5,
        metrics.start_rect[1] + metrics.start_rect[3] * 0.5,
        launcher_open || hover == DockHit::StartBtn,
    );
    draw_separator(
        dst,
        cw,
        ch,
        (metrics.start_rect[0] + metrics.start_rect[2] + 6.5) as i32,
        sep_y0,
        sep_y1,
    );

    // 3. Center: Pinned & Running App Icons with smooth 60 FPS Mexican-hat magnification!
    let icon_base_cy = metrics.pill_y as f32 + (metrics.pill_h as f32) * 0.47;
    let max_app_right = metrics.tray_rect[0] - 12.0;
    let mut tooltip: Option<(f32, &str)> = None;
    if hover == DockHit::StartBtn {
        tooltip = Some((
            metrics.start_rect[0] + metrics.start_rect[2] * 0.5,
            "Start · 2x Click: Optimizer",
        ));
    }

    for (idx, item) in items.iter().enumerate() {
        let cx = metrics.app_center_x(idx);
        if cx + SLOT_W * 0.5 > max_app_right {
            break;
        }
        let sc = scales.get(idx).copied().unwrap_or(1.0);
        let lift = ((sc - 1.0).max(0.0) / (MAG_PROFILE[0] - 1.0)) * MAG_LIFT;
        let size = ICON_BASE * sc;
        let ix = cx - size * 0.5;
        let iy = icon_base_cy - size * 0.5 - lift;

        // Subtle glass capsule glow under hovered, OLE drag-hovered, or active app
        let drag_prog = match ole_drag_hover {
            Some((di, p)) if di == idx => Some(p.clamp(0.0, 1.0)),
            _ => None,
        };
        if let Some(prog) = drag_prog {
            fill_rrect(
                dst,
                cw,
                ch,
                cx - 19.0,
                metrics.pill_y as f32 + 5.0,
                38.0,
                metrics.pill_h as f32 - 10.0,
                12.0,
                [10, 148, 255, 72],
            );
            fill_rrect(
                dst,
                cw,
                ch,
                cx - 13.0,
                metrics.pill_y as f32 + 5.0,
                26.0,
                1.2,
                0.6,
                [130, 218, 255, 190],
            );
            let drag_tip = if prog >= 0.99 {
                "Switching..."
            } else if item.hwnds.len() >= 2 {
                "Hold to pick window..."
            } else {
                "Hold to switch..."
            };
            tooltip = Some((cx, drag_tip));
        } else if hover == DockHit::App(idx) {
            fill_rrect(
                dst,
                cw,
                ch,
                cx - 19.0,
                metrics.pill_y as f32 + 5.0,
                38.0,
                metrics.pill_h as f32 - 10.0,
                12.0,
                [255, 255, 255, 26],
            );
            tooltip = Some((cx, item.label.as_str()));
        } else if item.active {
            fill_rrect(
                dst,
                cw,
                ch,
                cx - 19.0,
                metrics.pill_y as f32 + 5.0,
                38.0,
                metrics.pill_h as f32 - 10.0,
                12.0,
                [255, 255, 255, 16],
            );
        }

        let hwnd = item.hwnds.first().copied().unwrap_or(null_mut());
        if let Some(icon) =
            icons.get_or_extract_live(&item.key, &item.launch_path, hwnd, item.live_hicon)
        {
            blit_icon_scaled(dst, cw, ch, icon, ix, iy, size);
        } else {
            // Fallback clean glass tile if icon unavailable
            fill_rrect(dst, cw, ch, ix, iy, size, size, 8.0, [90, 140, 220, 220]);
        }

        // Subtle live Audio-Playing / App-Muted indicator badge on top-right of running dock icon
        if !item.hwnds.is_empty()
            && (!audio_ind.playing_exe_stems.is_empty() || !audio_ind.muted_exe_stems.is_empty())
        {
            let stem = exe_stem_lower_from_path(&item.launch_path);
            let is_playing = !stem.is_empty() && audio_ind.playing_exe_stems.iter().any(|s| s == &stem);
            let is_muted = !stem.is_empty() && audio_ind.muted_exe_stems.iter().any(|s| s == &stem);
            if is_playing || is_muted {
                let bx = ix + size - 7.5;
                let by = iy - 1.5;
                fill_rrect(dst, cw, ch, bx - 1.5, by - 1.5, 11.0, 11.0, 5.5, [14, 18, 28, 220]);
                if is_muted {
                    fill_rrect(dst, cw, ch, bx, by, 8.0, 8.0, 4.0, [242, 84, 84, 245]);
                    draw_segment(dst, cw, ch, bx + 2.2, by + 2.2, bx + 5.8, by + 5.8, 0.85, [255, 255, 255, 250]);
                } else {
                    fill_rrect(dst, cw, ch, bx, by, 8.0, 8.0, 4.0, [34, 214, 152, 248]);
                    // Tiny crisp 3-bar soundwave glyph inside the badge
                    fill_rrect(dst, cw, ch, bx + 1.8, by + 3.4, 1.1, 2.8, 0.5, [12, 24, 20, 245]);
                    fill_rrect(dst, cw, ch, bx + 3.45, by + 1.9, 1.1, 4.3, 0.5, [12, 24, 20, 245]);
                    fill_rrect(dst, cw, ch, bx + 5.1, by + 2.9, 1.1, 3.3, 0.5, [12, 24, 20, 245]);
                }
            }
        }

        // Running app indicator dot/pill (or glowing spring-loaded hold progress bar during OLE file drag!)
        if let Some(prog) = drag_prog {
            let y_bar = (metrics.pill_y + metrics.pill_h) as f32 - 6.5;
            let bw = 28.0f32;
            fill_rrect(dst, cw, ch, cx - bw * 0.5, y_bar, bw, 3.5, 1.75, [255, 255, 255, 38]);
            let fw = (bw * prog).max(3.5);
            fill_rrect(dst, cw, ch, cx - bw * 0.5, y_bar, fw, 3.5, 1.75, [86, 212, 255, 255]);
        } else if !item.hwnds.is_empty() {
            let y_dot = (metrics.pill_y + metrics.pill_h) as f32 - 6.0;
            let count = item.hwnds.len();
            if count == 1 {
                let (dw, col) = if item.active {
                    (14.0, [10, 132, 255, 255]) // Bright Lucent accent pill for active app
                } else {
                    (5.0, [235, 235, 245, 165]) // Soft translucent dot for running background app
                };
                fill_rrect(dst, cw, ch, cx - dw * 0.5, y_dot, dw, 3.0, 1.5, col);
            } else {
                let dots = count.min(3);
                let dot_w = 4.5f32;
                let gap = 3.0f32;
                let total_w = dots as f32 * dot_w + (dots - 1) as f32 * gap;
                let x0 = cx - total_w * 0.5;
                let col = if item.active {
                    [10, 132, 255, 255]
                } else {
                    [235, 238, 248, 195]
                };
                for d in 0..dots {
                    let dx = x0 + d as f32 * (dot_w + gap);
                    fill_rrect(dst, cw, ch, dx, y_dot, dot_w, 3.0, 1.5, col);
                }
            }
        }
    }

    // 4. Right separator before Tray ^ / Quick Settings / Stats
    draw_separator(
        dst,
        cw,
        ch,
        (metrics.tray_rect[0] - 6.5) as i32,
        sep_y0,
        sep_y1,
    );

    // 4a. Stacked Mini-Button Column (same 26x40 footprint):
    //     Top: Hidden Tray Icons `^` Chevron  |  Bottom: Quick Terminal (`>_` PowerShell / CMD)
    let draw_mini_tile = |dst: &mut [u8], r: [f32; 4], hovered: bool, active: bool| {
        let bg = if active {
            [10, 132, 255, 68]
        } else if hovered {
            [255, 255, 255, 34]
        } else {
            [255, 255, 255, 16]
        };
        fill_rrect(dst, cw, ch, r[0], r[1], r[2], r[3], 7.5, bg);
        fill_rrect(
            dst,
            cw,
            ch,
            r[0] + 4.0,
            r[1],
            r[2] - 8.0,
            1.0,
            0.5,
            [255, 255, 255, if hovered || active { 64 } else { 32 }],
        );
    };

    // Top half: `^` Hidden Icons
    draw_mini_tile(dst, metrics.tray_rect, hover == DockHit::TrayBtn, tray_open);
    let tr = metrics.tray_rect;
    let tcx = tr[0] + tr[2] * 0.5;
    let tcy = tr[1] + tr[3] * 0.5;
    let chev_col = if tray_open || hover == DockHit::TrayBtn {
        [110, 188, 255, 255]
    } else {
        [235, 238, 246, 225]
    };
    let dir = if tray_open { 1.0f32 } else { -1.0f32 };
    draw_segment(dst, cw, ch, tcx - 3.8, tcy - dir * 1.8, tcx, tcy + dir * 2.0, 0.8, chev_col);
    draw_segment(dst, cw, ch, tcx, tcy + dir * 2.0, tcx + 3.8, tcy - dir * 1.8, 0.8, chev_col);
    if hover == DockHit::TrayBtn {
        tooltip = Some((tcx, "Hidden Icons"));
    }

    // Bottom half: `>_` Quick PowerShell / CMD Terminal Button
    draw_mini_tile(dst, metrics.term_rect, hover == DockHit::TermBtn, false);
    let mr = metrics.term_rect;
    let mcx = mr[0] + mr[2] * 0.5;
    let mcy = mr[1] + mr[3] * 0.5;
    let prompt_col = if hover == DockHit::TermBtn {
        [96, 206, 255, 255]
    } else {
        [120, 194, 255, 235]
    };
    let bar_col = if hover == DockHit::TermBtn {
        [252, 254, 255, 255]
    } else {
        [232, 238, 248, 220]
    };
    // Crisp `>` chevron on left + `_` cursor bar on right (`>_`)
    draw_segment(dst, cw, ch, mcx - 5.2, mcy - 3.0, mcx - 1.6, mcy, 0.82, prompt_col);
    draw_segment(dst, cw, ch, mcx - 1.6, mcy, mcx - 5.2, mcy + 3.0, 0.82, prompt_col);
    draw_segment(dst, cw, ch, mcx + 0.6, mcy + 2.8, mcx + 5.2, mcy + 2.8, 0.82, bar_col);
    if hover == DockHit::TermBtn {
        tooltip = Some((mcx, "PowerShell (Double-click: Admin)"));
    }

    // 4b. Second Stacked Mini-Button Column (matching 26x40 footprint):
    //     Top: AI Limit Monitor (Sparkle Gauge)  |  Bottom: Screen Time Today
    draw_mini_tile(dst, metrics.ai_rect, hover == DockHit::AiBtn, ai_open);
    let ar = metrics.ai_rect;
    let acx = ar[0] + ar[2] * 0.5;
    let acy = ar[1] + ar[3] * 0.5;
    let ai_ring_col = if ai_open || hover == DockHit::AiBtn {
        [110, 206, 255, 255]
    } else {
        [192, 212, 240, 215]
    };
    let ai_star_col = if ai_open || hover == DockHit::AiBtn {
        [244, 250, 255, 255]
    } else {
        [136, 208, 255, 240]
    };
    // Crisp open-bottom quota gauge arc + 4-point AI sparkle right inside
    draw_arc(dst, cw, ch, acx, acy + 0.3, 5.1, 0.78, -PI * 1.28, PI * 0.28, ai_ring_col);
    draw_segment(dst, cw, ch, acx, acy - 3.1, acx, acy + 3.1, 0.76, ai_star_col);
    draw_segment(dst, cw, ch, acx - 3.1, acy, acx + 3.1, acy, 0.76, ai_star_col);
    fill_rrect(dst, cw, ch, acx - 1.15, acy - 1.15, 2.3, 2.3, 1.15, ai_star_col);
    if let Some(pct) = ai_lowest_pct {
        let pip_col = if pct <= 15 {
            [255, 78, 70, 255]
        } else if pct <= 45 {
            [255, 194, 68, 255]
        } else {
            [58, 224, 120, 255]
        };
        fill_rrect(dst, cw, ch, ar[0] + ar[2] - 6.0, ar[1] + 2.5, 4.0, 4.0, 2.0, pip_col);
    }
    if hover == DockHit::AiBtn {
        tooltip = Some((acx, ai_tooltip.unwrap_or("AI Limit Monitor")));
    }

    draw_mini_tile(dst, metrics.usage_rect, hover == DockHit::UsageBtn, usage_open);
    let ur = metrics.usage_rect;
    let ucx = ur[0] + ur[2] * 0.5;
    let ucy = ur[1] + ur[3] * 0.5;
    let bar_hi = if usage_open || hover == DockHit::UsageBtn {
        [110, 212, 255, 255]
    } else {
        [170, 210, 252, 225]
    };
    let bar_lo = if usage_open || hover == DockHit::UsageBtn {
        [244, 248, 255, 250]
    } else {
        [222, 228, 240, 210]
    };
    // Crisp 3-bar mini chart icon for Screen Time Today
    fill_rrect(dst, cw, ch, ucx - 5.2, ucy - 0.2, 2.4, 4.6, 1.0, bar_lo);
    fill_rrect(dst, cw, ch, ucx - 1.2, ucy - 4.0, 2.4, 8.4, 1.0, bar_hi);
    fill_rrect(dst, cw, ch, ucx + 2.8, ucy - 1.8, 2.4, 6.2, 1.0, bar_lo);
    if hover == DockHit::UsageBtn {
        tooltip = Some((ucx, "Screen Time Today"));
    }

    // 5. System Stats Glass Capsule (CPU%, RAM%, Battery%, Volume%)
    draw_widget_card(
        dst,
        cw,
        ch,
        metrics.stats_rect,
        hover == DockHit::SysStats,
        false,
    );
    if hover == DockHit::SysStats {
        tooltip = Some((
            metrics.stats_rect[0] + 48.0,
            "Task Manager (Double-click: Performance)",
        ));
    }

    let sx = metrics.stats_rect[0] + 8.0;
    let top_line_y = metrics.stats_rect[1] as i32 + 6;
    let bot_line_y = metrics.stats_rect[1] as i32 + 21;

    // CPU dot + text (zero heap allocation via stack string)
    fill_rrect(
        dst,
        cw,
        ch,
        sx,
        top_line_y as f32 + 4.0,
        5.0,
        5.0,
        2.5,
        status_color(sys.cpu_pct),
    );
    let mut cpu_str = StackStr::new();
    let _ = write!(cpu_str, "CPU {:>2}%", sys.cpu_pct);
    text.draw(
        dst,
        cw,
        ch,
        text.font_small_10,
        cpu_str.as_str(),
        sx as i32 + 8,
        top_line_y,
        [242, 244, 248, 240],
    );

    // RAM dot + text
    fill_rrect(
        dst,
        cw,
        ch,
        sx,
        bot_line_y as f32 + 4.0,
        5.0,
        5.0,
        2.5,
        status_color(sys.ram_pct),
    );
    let mut ram_str = StackStr::new();
    let _ = write!(ram_str, "RAM {:>2}%", sys.ram_pct);
    text.draw(
        dst,
        cw,
        ch,
        text.font_small_10,
        ram_str.as_str(),
        sx as i32 + 8,
        bot_line_y,
        [225, 228, 240, 210],
    );

    // Battery widget (if laptop has battery)
    let mut cur_x = metrics.bat_rect[0];
    if let Some(bat) = sys.battery_pct {
        draw_separator(
            dst,
            cw,
            ch,
            (cur_x - 2.0) as i32,
            metrics.stats_rect[1] as i32 + 8,
            (metrics.stats_rect[1] + metrics.stats_rect[3]) as i32 - 8,
        );
        if hover == DockHit::Battery || power_open {
            fill_rrect(
                dst,
                cw,
                ch,
                metrics.bat_rect[0] + 1.0,
                metrics.bat_rect[1] + 2.0,
                metrics.bat_rect[2] - 2.0,
                metrics.bat_rect[3] - 4.0,
                11.0,
                if power_open {
                    [10, 132, 255, 68]
                } else {
                    [255, 255, 255, 24]
                },
            );
            if hover == DockHit::Battery {
                tooltip = Some((
                    metrics.bat_rect[0] + metrics.bat_rect[2] * 0.5,
                    "Battery & Power",
                ));
            }
        }
        let bat_col = if sys.charging {
            [48, 209, 88, 255]
        } else if sys.energy_saver {
            [76, 224, 128, 255]
        } else if bat <= 20 {
            [255, 69, 58, 255]
        } else if bat <= 40 {
            [255, 179, 64, 255]
        } else {
            [240, 242, 248, 235]
        };
        // Mini battery outline + fill bar (+ gold lightning bolt when charging, or emerald leaf badge when Energy Saver is ON!)
        let by = top_line_y as f32 + 2.0;
        let has_prefix = sys.charging || sys.energy_saver;
        let bx = if has_prefix {
            cur_x + (metrics.bat_rect[2] - 28.0) * 0.5 + 8.0
        } else {
            cur_x + (metrics.bat_rect[2] - 20.0) * 0.5
        };
        if sys.charging {
            draw_bolt_icon(dst, cw, ch, bx - 5.2, by + 4.5, [255, 214, 10, 255]);
        } else if sys.energy_saver {
            // Crisp mini green leaf silhouette signaling Energy Saver ON right on the dock
            let lx = bx - 5.4;
            let ly = by + 4.5;
            draw_arc(dst, cw, ch, lx + 0.4, ly + 0.6, 3.0, 0.72, -PI * 0.9, -0.1, [82, 236, 134, 255]);
            draw_arc(dst, cw, ch, lx - 0.8, ly - 0.8, 3.0, 0.72, 0.12, PI * 0.88, [82, 236, 134, 255]);
            draw_segment(dst, cw, ch, lx - 2.4, ly + 2.5, lx + 1.8, ly - 1.5, 0.65, [82, 236, 134, 255]);
        }
        fill_rrect(dst, cw, ch, bx, by, 18.0, 9.0, 2.5, [255, 255, 255, 45]);
        let fill_w = ((bat as f32 / 100.0) * 14.0).max(2.0);
        fill_rrect(dst, cw, ch, bx + 2.0, by + 2.0, fill_w, 5.0, 1.5, bat_col);
        fill_rrect(
            dst,
            cw,
            ch,
            bx + 18.5,
            by + 2.5,
            2.0,
            4.0,
            1.0,
            [255, 255, 255, 110],
        );
        let mut bat_label = StackStr::new();
        let _ = write!(bat_label, "{bat}%");
        text.draw_centered(
            dst,
            cw,
            ch,
            text.font_small_10,
            bat_label.as_str(),
            cur_x + metrics.bat_rect[2] * 0.5,
            bot_line_y,
            [235, 238, 245, 225],
        );
        cur_x += metrics.bat_rect[2];
    }

    // Volume + Quick Controls mini-capsule (click opens Liquid-Glass Quick Control Center, double-click mutes, scroll adjusts!)
    let vr = metrics.vol_rect;
    draw_separator(
        dst,
        cw,
        ch,
        (vr[0] - 2.0) as i32,
        metrics.stats_rect[1] as i32 + 8,
        (metrics.stats_rect[1] + metrics.stats_rect[3]) as i32 - 8,
    );
    let mic_tip: String;
    if hover == DockHit::Volume || control_open {
        fill_rrect(
            dst,
            cw,
            ch,
            vr[0] + 1.0,
            vr[1] + 2.0,
            vr[2] - 2.0,
            vr[3] - 4.0,
            11.0,
            if control_open {
                [10, 132, 255, 68]
            } else {
                [255, 255, 255, 26]
            },
        );
        if hover == DockHit::Volume && !control_open {
            if let Some(ref mic_app) = audio_ind.mic_active_app {
                mic_tip = if audio_ind.mic_muted {
                    format!("Mic Muted ({mic_app}) · Volume & Quick Controls")
                } else {
                    format!("Mic Active · {mic_app} · Volume & Quick Controls")
                };
                tooltip = Some((vr[0] + vr[2] * 0.5, mic_tip.as_str()));
            } else {
                tooltip = Some((vr[0] + vr[2] * 0.5, "Volume & Quick Controls"));
            }
        }
    }
    // macOS-style orange Microphone Active privacy dot when any app is capturing audio!
    if audio_ind.mic_active_app.is_some() {
        let dot_x = vr[0] + 4.0;
        let dot_y = vr[1] + 4.0;
        if audio_ind.mic_muted {
            draw_ring(dst, cw, ch, dot_x + 2.5, dot_y + 2.5, 2.4, 0.9, [255, 149, 0, 195]);
        } else {
            fill_rrect(dst, cw, ch, dot_x - 1.0, dot_y - 1.0, 7.0, 7.0, 3.5, [255, 149, 0, 72]);
            fill_rrect(dst, cw, ch, dot_x, dot_y, 5.0, 5.0, 2.5, [255, 149, 0, 255]);
        }
    }
    let top_cy = top_line_y as f32 + 6.5;
    let has_wireless_col = sys.wifi_on || sys.bt_on;
    let main_cx = if has_wireless_col {
        vr[0] + vr[2] * 0.40
    } else {
        vr[0] + vr[2] * 0.50
    };
    // Hero Speaker icon centered directly above the percentage!
    if sys.muted {
        let sx = main_cx - 7.0;
        draw_speaker_icon(dst, cw, ch, sx, top_cy, true, [235, 238, 246, 220]);
    } else {
        let sx = main_cx - 6.0;
        draw_speaker_icon(dst, cw, ch, sx, top_cy, false, [242, 245, 252, 240]);
        let wcx = sx + 6.6;
        if sys.volume_pct > 0 {
            draw_arc(dst, cw, ch, wcx, top_cy, 2.8, 0.70, -0.76, 0.76, [72, 168, 255, 245]);
        }
        if sys.volume_pct >= 50 {
            draw_arc(dst, cw, ch, wcx, top_cy, 4.8, 0.70, -0.76, 0.76, [72, 168, 255, 200]);
        }
    }

    // Right status column: compact mini Wi-Fi (top) + compact mini Bluetooth (directly below),
    // each visible ONLY when its radio is ON (disappears completely when OFF).
    // Connected -> bright blue-ish; ON but not connected -> muted grey-ish.
    let mx = vr[0] + vr[2] - 8.5;
    if sys.wifi_on {
        let wy = top_cy + 1.4;
        let wifi_col = if sys.wifi_connected {
            if control_open {
                [132, 214, 255, 255]
            } else {
                [88, 194, 255, 250]
            }
        } else if control_open {
            [176, 184, 198, 205]
        } else {
            [152, 160, 174, 175]
        };
        draw_arc(dst, cw, ch, mx, wy, 3.6, 0.56, -PI * 0.78, -PI * 0.22, wifi_col);
        draw_arc(dst, cw, ch, mx, wy, 1.9, 0.56, -PI * 0.78, -PI * 0.22, wifi_col);
        fill_rrect(dst, cw, ch, mx - 0.75, wy - 0.3, 1.5, 1.5, 0.75, wifi_col);
    }
    if sys.bt_on {
        let by = bot_line_y as f32 + 6.2;
        let bt_col = if sys.bt_connected {
            if control_open {
                [132, 214, 255, 255]
            } else {
                [88, 194, 255, 250]
            }
        } else if control_open {
            [176, 184, 198, 205]
        } else {
            [152, 160, 174, 175]
        };
        draw_segment(dst, cw, ch, mx, by - 3.6, mx, by + 3.6, 0.58, bt_col);
        draw_segment(dst, cw, ch, mx, by - 3.6, mx + 2.3, by - 1.7, 0.58, bt_col);
        draw_segment(dst, cw, ch, mx + 2.3, by - 1.7, mx - 2.1, by + 1.8, 0.58, bt_col);
        draw_segment(dst, cw, ch, mx, by + 3.6, mx + 2.3, by + 1.7, 0.58, bt_col);
        draw_segment(dst, cw, ch, mx + 2.3, by + 1.7, mx - 2.1, by - 1.8, 0.58, bt_col);
    }

    let mut vol_buf = StackStr::new();
    let vol_txt = if sys.muted {
        "Mute"
    } else {
        let _ = write!(vol_buf, "{}%", sys.volume_pct);
        vol_buf.as_str()
    };
    text.draw_centered(
        dst,
        cw,
        ch,
        text.font_small_10,
        vol_txt,
        main_cx,
        bot_line_y,
        if sys.muted {
            [255, 120, 110, 240]
        } else {
            [235, 238, 245, 225]
        },
    );

    // 6. Clock & Date Glass Capsule (click opens Custom Calendar & Focus or native Win+N!)
    draw_widget_card(
        dst,
        cw,
        ch,
        metrics.clock_rect,
        hover == DockHit::Clock,
        calendar_open,
    );
    let clock_cx = metrics.clock_rect[0] + metrics.clock_rect[2] * 0.5;
    text.draw_centered(
        dst,
        cw,
        ch,
        text.font_semi_12,
        &sys.time_str,
        clock_cx,
        metrics.clock_rect[1] as i32 + 5,
        [245, 245, 247, 255],
    );
    if let Some(f_mmss) = focus_mmss {
        let mut focus_lbl = String::with_capacity(14);
        let _ = write!(&mut focus_lbl, "Focus {f_mmss}");
        text.draw_centered(
            dst,
            cw,
            ch,
            text.font_small_10,
            &focus_lbl,
            clock_cx,
            metrics.clock_rect[1] as i32 + 21,
            [110, 210, 255, 245],
        );
    } else {
        text.draw_centered(
            dst,
            cw,
            ch,
            text.font_small_10,
            &sys.date_str,
            clock_cx,
            metrics.clock_rect[1] as i32 + 21,
            [235, 235, 245, 170],
        );
    }
    if sys.dnd_on {
        // Subtle purple-indigo Do Not Disturb indicator dot in top-right of clock capsule
        fill_rrect(
            dst,
            cw,
            ch,
            metrics.clock_rect[0] + metrics.clock_rect[2] - 8.5,
            metrics.clock_rect[1] + 4.5,
            4.5,
            4.5,
            2.25,
            [176, 132, 255, 245],
        );
    }
    if hover == DockHit::Clock {
        let tip = if focus_mmss.is_some() {
            "Focus Active · Calendar & Clock"
        } else if sys.dnd_on {
            "Do Not Disturb · Calendar & Focus"
        } else {
            "Calendar & Focus"
        };
        tooltip = Some((clock_cx, tip));
    }

    // 6b. Far-right empty "Show Desktop" sliver button (minimizes all open windows -> Desktop!)
    let dr = metrics.desktop_rect;
    draw_separator(
        dst,
        cw,
        ch,
        (dr[0] - 4.5) as i32,
        sep_y0,
        sep_y1,
    );
    fill_rrect(
        dst,
        cw,
        ch,
        dr[0],
        dr[1] + 2.0,
        dr[2],
        dr[3] - 4.0,
        8.0,
        if hover == DockHit::ShowDesktop {
            [255, 255, 255, 44]
        } else {
            [255, 255, 255, 12]
        },
    );
    if hover == DockHit::ShowDesktop {
        tooltip = Some((dr[0] + dr[2] * 0.5, "Show Desktop"));
    }

    // 6c. Top-edge popping Auto-Hide / Never-Hide Toggle Tab right above the `|` divider:
    //     Yellow = Auto-Hide | Green = Never Hide (Pinned)
    if show_pin_tab {
        let pr = metrics.pin_rect;
        let pin_hov = hover == DockHit::PinDock;
        let lift = if pin_hov { 1.5 } else { 0.0 };
        let py_tab = pr[1] - lift;
        let (rim_col, fill_col, icon_col) = if auto_hide_dock {
            // Yellow: Auto-Hide
            (
                [255, 214, 10, if pin_hov { 235 } else { 175 }],
                [36, 32, 18, if pin_hov { 242 } else { 228 }],
                [255, 218, 52, 255],
            )
        } else {
            // Green: Never Hide (Pinned)
            (
                [48, 209, 88, if pin_hov { 235 } else { 175 }],
                [18, 36, 24, if pin_hov { 242 } else { 228 }],
                [72, 232, 114, 255],
            )
        };
        // Subtle outer shadow + glowing colored border + dark obsidian glass core + inner tint
        fill_rrect(dst, cw, ch, pr[0] - 1.0, py_tab - 1.0, pr[2] + 2.0, pr[3] + 2.0, 9.5, [0, 0, 0, 95]);
        fill_rrect(dst, cw, ch, pr[0], py_tab, pr[2], pr[3], 8.5, rim_col);
        fill_rrect(dst, cw, ch, pr[0] + 1.1, py_tab + 1.1, pr[2] - 2.2, pr[3] - 2.2, 7.5, fill_col);
        let tint = if auto_hide_dock {
            [255, 204, 10, if pin_hov { 58 } else { 32 }]
        } else {
            [48, 209, 88, if pin_hov { 62 } else { 34 }]
        };
        fill_rrect(dst, cw, ch, pr[0] + 1.1, py_tab + 1.1, pr[2] - 2.2, pr[3] - 2.2, 7.5, tint);
        draw_pin_icon(
            dst,
            cw,
            ch,
            pr[0] + pr[2] * 0.5,
            py_tab + pr[3] * 0.5,
            !auto_hide_dock,
            icon_col,
        );
        if pin_hov {
            tooltip = Some((
                pr[0] + pr[2] * 0.5,
                if auto_hide_dock {
                    "Auto-Hide (Click to Pin)"
                } else {
                    "Always Visible (Click to Auto-Hide)"
                },
            ));
        }
    }

    // 7. Floating Tooltip Label Pill right above the hovered item (never clips, overflows, or panics!)
    if !launcher_open
        && !tray_open
        && !power_open
        && !control_open
        && !calendar_open
        && !ai_open
        && !usage_open
        && !winlist_open
    {
        if let Some((tip_cx, label)) = tooltip {
            let (lw, lh) = text.measure(text.font_small_10, label);
            let max_tip_w = (cw as f32 - 12.0).max(24.0);
            let tip_w = ((lw + 18) as f32).min(max_tip_w);
            let tip_h = (lh + 8).max(19) as f32;
            let tip_x = (tip_cx - tip_w * 0.5).clamp(6.0, (cw as f32 - tip_w - 6.0).max(6.0));
            let tip_y = 2.0;
            fill_rrect(dst, cw, ch, tip_x, tip_y, tip_w, tip_h, 9.5, [20, 22, 28, 232]);
            // Crisp 1px top highlight on tooltip
            fill_rrect(
                dst,
                cw,
                ch,
                tip_x + 4.0,
                tip_y,
                tip_w - 8.0,
                1.2,
                0.5,
                [255, 255, 255, 72],
            );
            text.draw_clipped(
                dst,
                cw,
                ch,
                text.font_small_10,
                label,
                (tip_x + 9.0) as i32,
                (tip_y + 3.0) as i32,
                (tip_w - 18.0).max(12.0) as i32,
                [248, 249, 252, 250],
            );
        }
    }

    let _ = cur_x;
}

// ---------------------------------------------------------------- Liquid-Glass Quick App Search Launcher

pub const LAUNCHER_W: i32 = 430;
pub const LAUNCHER_H: i32 = 380;
pub const LAUNCHER_PAD: i32 = 12;
pub const LAUNCHER_ROW_Y0: i32 = 66;
pub const LAUNCHER_ROW_H: i32 = 38;
pub const LAUNCHER_MAX_ROWS: usize = 6;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LauncherHit {
    None,
    Row(usize),
    LockBtn,
    SleepBtn,
    RestoreTaskbarBtn,
}

pub fn launcher_hit_test(px: i32, py: i32, row_count: usize) -> LauncherHit {
    let x = px - LAUNCHER_PAD;
    let y = py - LAUNCHER_PAD;
    let inner_w = LAUNCHER_W - LAUNCHER_PAD * 2;
    let inner_h = LAUNCHER_H - LAUNCHER_PAD * 2;
    if x < 0 || x >= inner_w || y < 0 || y >= inner_h {
        return LauncherHit::None;
    }

    // Bottom quick action buttons bar (y in [inner_h - 40 .. inner_h - 8])
    if y >= inner_h - 42 && y <= inner_h - 8 {
        if x >= 14 && x <= 90 {
            return LauncherHit::LockBtn;
        }
        if x >= 98 && x <= 174 {
            return LauncherHit::SleepBtn;
        }
        if x >= inner_w - 146 && x <= inner_w - 14 {
            return LauncherHit::RestoreTaskbarBtn;
        }
        return LauncherHit::None;
    }

    if y >= LAUNCHER_ROW_Y0 && x >= 12 && x <= inner_w - 12 {
        let idx = ((y - LAUNCHER_ROW_Y0) / LAUNCHER_ROW_H) as usize;
        if idx < row_count.min(LAUNCHER_MAX_ROWS) {
            return LauncherHit::Row(idx);
        }
    }
    LauncherHit::None
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn render_launcher(
    dst: &mut [u8],
    query: &str,
    results: &[&SearchEntry],
    selected: usize,
    hover: LauncherHit,
    icons: &mut IconCache,
    text: &TextPainter,
) {
    let cw = LAUNCHER_W;
    let ch = LAUNCHER_H;

    let px = LAUNCHER_PAD as f32;
    let py = LAUNCHER_PAD as f32;
    let pw = (cw - LAUNCHER_PAD * 2) as f32;
    let ph = (ch - LAUNCHER_PAD * 2) as f32;

    blit_cached_liquid_glass_panel(&POPUP_GLASS_CACHE, dst, cw, ch, px, py, pw, ph, 20.0, 0.90);

    // Search input glass box (specular lip stays strictly inside the rounded corners)
    let box_x = px + 14.0;
    let box_y = py + 14.0;
    let box_w = pw - 28.0;
    let box_h = 38.0;
    fill_rrect(dst, cw, ch, box_x, box_y, box_w, box_h, 12.0, [255, 255, 255, 22]);
    fill_rrect(
        dst,
        cw,
        ch,
        box_x + 12.0,
        box_y,
        box_w - 24.0,
        1.0,
        0.5,
        [255, 255, 255, 34],
    );

    if query.is_empty() {
        text.draw(
            dst,
            cw,
            ch,
            text.font_bold_13,
            "Search apps, settings...",
            (box_x + 14.0) as i32,
            (box_y + 10.0) as i32,
            [235, 235, 245, 130],
        );
    } else {
        let display = format!("{query}|");
        text.draw(
            dst,
            cw,
            ch,
            text.font_bold_13,
            &display,
            (box_x + 14.0) as i32,
            (box_y + 10.0) as i32,
            [248, 249, 252, 255],
        );
    }

    // Search results list
    if results.is_empty() {
        text.draw(
            dst,
            cw,
            ch,
            text.font_reg_11,
            "No matching apps found",
            (px + 24.0) as i32,
            (py + LAUNCHER_ROW_Y0 as f32 + 12.0) as i32,
            [235, 235, 245, 145],
        );
    } else {
        for (idx, entry) in results.iter().take(LAUNCHER_MAX_ROWS).enumerate() {
            let ry = py + (LAUNCHER_ROW_Y0 + idx as i32 * LAUNCHER_ROW_H) as f32;
            let rx = px + 12.0;
            let rw = pw - 24.0;
            let rh = (LAUNCHER_ROW_H - 4) as f32;

            let is_sel = idx == selected;
            let is_hov = hover == LauncherHit::Row(idx);
            if is_sel {
                fill_rrect(dst, cw, ch, rx, ry, rw, rh, 10.0, [10, 132, 255, 76]);
            } else if is_hov {
                fill_rrect(dst, cw, ch, rx, ry, rw, rh, 10.0, [255, 255, 255, 26]);
            }

            if let Some(icon) = icons.get_or_extract(&entry.path, &entry.path, null_mut()) {
                blit_icon_scaled(dst, cw, ch, icon, rx + 8.0, ry + 5.0, 24.0);
            } else {
                fill_rrect(dst, cw, ch, rx + 8.0, ry + 5.0, 24.0, 24.0, 6.0, [90, 130, 210, 190]);
            }

            let (sub_w, _) = text.measure(text.font_small_10, &entry.subtitle);
            let name_max_w = (rw as i32 - 42 - sub_w - 22).max(60);
            text.draw_clipped(
                dst,
                cw,
                ch,
                text.font_semi_12,
                &entry.name,
                (rx + 42.0) as i32,
                (ry + 9.0) as i32,
                name_max_w,
                [246, 247, 250, 252],
            );

            text.draw(
                dst,
                cw,
                ch,
                text.font_small_10,
                &entry.subtitle,
                (rx + rw - sub_w as f32 - 12.0) as i32,
                (ry + 11.0) as i32,
                [235, 235, 245, 135],
            );
        }
    }

    // Bottom quick actions bar (Lock, Sleep, Show Taskbar)
    let bot_y = py + ph - 40.0;
    fill_rrect(
        dst,
        cw,
        ch,
        px + 14.0,
        bot_y - 6.0,
        pw - 28.0,
        1.0,
        0.5,
        [255, 255, 255, 24],
    );

    let draw_pill_btn = |dst: &mut [u8], bx: f32, bw: f32, label: &str, hov: bool| {
        fill_rrect(
            dst,
            cw,
            ch,
            bx,
            bot_y,
            bw,
            28.0,
            9.0,
            if hov {
                [255, 255, 255, 36]
            } else {
                [255, 255, 255, 16]
            },
        );
        text.draw_centered(
            dst,
            cw,
            ch,
            text.font_small_10,
            label,
            bx + bw * 0.5,
            (bot_y + 7.0) as i32,
            [240, 242, 248, 235],
        );
    };

    draw_pill_btn(dst, px + 14.0, 76.0, "Lock", hover == LauncherHit::LockBtn);
    draw_pill_btn(dst, px + 98.0, 76.0, "Sleep", hover == LauncherHit::SleepBtn);
    draw_pill_btn(
        dst,
        px + pw - 146.0,
        132.0,
        "Restore Taskbar",
        hover == LauncherHit::RestoreTaskbarBtn,
    );
}

// ---------------------------------------------------------------- Liquid-Glass Hidden Tray Popup (`^`)

pub const TRAY_PAD: i32 = 12;
pub const TRAY_COLS: usize = 4;
pub const TRAY_CELL: i32 = 42;
pub const TRAY_INNER_PAD: i32 = 10;
pub const TRAY_FOOTER_H: i32 = 24;
const TRAY_DRIVE_COLS: usize = 3;
const TRAY_DRIVE_TILE_W: i32 = 58;
const TRAY_DRIVE_TILE_H: i32 = 36;
const TRAY_DRIVE_GAP: i32 = 6;
const TRAY_DRIVE_HDR_H: i32 = 18;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TrayHit {
    None,
    Drive(usize),
    DrivesMoreToggle,
    App(usize),
}

pub fn tray_primary_drive_count(drives: &[DriveInfo]) -> usize {
    if drives.is_empty() {
        return 0;
    }
    let fixed = drives.iter().filter(|d| d.kind == DriveKind::Fixed).count();
    if fixed > 0 {
        fixed.min(3)
    } else {
        drives.len().min(3)
    }
}

fn tray_visible_drive_count(drives: &[DriveInfo], expanded: bool) -> usize {
    if drives.is_empty() {
        return 0;
    }
    let primary = tray_primary_drive_count(drives);
    if expanded {
        drives.len()
    } else {
        primary
    }
}

fn tray_drives_block_h(drives: &[DriveInfo], expanded: bool) -> i32 {
    let vis = tray_visible_drive_count(drives, expanded);
    if vis == 0 {
        return 0;
    }
    let rows = ((vis + TRAY_DRIVE_COLS - 1) / TRAY_DRIVE_COLS) as i32;
    TRAY_DRIVE_HDR_H + rows * TRAY_DRIVE_TILE_H + (rows - 1).max(0) * TRAY_DRIVE_GAP + 10
}

pub fn tray_popup_size(count: usize, drives: &[DriveInfo], drives_expanded: bool) -> (i32, i32) {
    let cols = count.clamp(1, TRAY_COLS) as i32;
    let rows = if count == 0 {
        1
    } else {
        ((count + TRAY_COLS - 1) / TRAY_COLS) as i32
    };
    let min_w = if drives.is_empty() { 168 } else { 208 };
    let inner_w = (cols * TRAY_CELL + TRAY_INNER_PAD * 2).max(min_w);
    let drives_h = tray_drives_block_h(drives, drives_expanded);
    let inner_h = drives_h + rows * TRAY_CELL + TRAY_INNER_PAD * 2 + TRAY_FOOTER_H;
    (inner_w + TRAY_PAD * 2, inner_h + TRAY_PAD * 2)
}

fn tray_more_btn_rect(cw: i32) -> [f32; 4] {
    let px = TRAY_PAD as f32;
    let pw = (cw - TRAY_PAD * 2) as f32;
    [px + pw - 50.0, (TRAY_PAD + TRAY_INNER_PAD - 2) as f32, 40.0, 16.0]
}

fn tray_drive_tile_rect(cw: i32, idx: usize, vis_count: usize) -> [f32; 4] {
    let row = idx / TRAY_DRIVE_COLS;
    let col = idx % TRAY_DRIVE_COLS;
    let row_items = (vis_count - row * TRAY_DRIVE_COLS).min(TRAY_DRIVE_COLS) as i32;
    let row_w = row_items * TRAY_DRIVE_TILE_W + (row_items - 1).max(0) * TRAY_DRIVE_GAP;
    let x0 = (cw - row_w) as f32 * 0.5;
    let y0 = (TRAY_PAD + TRAY_INNER_PAD + TRAY_DRIVE_HDR_H) as f32;
    [
        x0 + (col as i32 * (TRAY_DRIVE_TILE_W + TRAY_DRIVE_GAP)) as f32,
        y0 + (row as i32 * (TRAY_DRIVE_TILE_H + TRAY_DRIVE_GAP)) as f32,
        TRAY_DRIVE_TILE_W as f32,
        TRAY_DRIVE_TILE_H as f32,
    ]
}

pub fn tray_popup_hit_test(
    px: i32,
    py: i32,
    count: usize,
    drives: &[DriveInfo],
    drives_expanded: bool,
) -> TrayHit {
    let (w, _) = tray_popup_size(count, drives, drives_expanded);
    let vis_drives = tray_visible_drive_count(drives, drives_expanded);
    let has_more = drives.len() > tray_primary_drive_count(drives);

    if has_more && cal_hit_rect(px, py, tray_more_btn_rect(w)) {
        return TrayHit::DrivesMoreToggle;
    }
    for i in 0..vis_drives {
        if cal_hit_rect(px, py, tray_drive_tile_rect(w, i, vis_drives)) {
            return TrayHit::Drive(i);
        }
    }

    if count == 0 {
        return TrayHit::None;
    }
    let cols = count.clamp(1, TRAY_COLS) as i32;
    let rows = ((count + TRAY_COLS - 1) / TRAY_COLS) as i32;
    let grid_w = cols * TRAY_CELL;
    let grid_h = rows * TRAY_CELL;
    let grid_x0 = (w - grid_w) / 2;
    let grid_y0 = TRAY_PAD + TRAY_INNER_PAD + tray_drives_block_h(drives, drives_expanded);
    let gx = px - grid_x0;
    let gy = py - grid_y0;
    if gx < 0 || gy < 0 || gx >= grid_w || gy >= grid_h {
        return TrayHit::None;
    }
    let col = (gx / TRAY_CELL) as usize;
    let row = (gy / TRAY_CELL) as usize;
    let idx = row * TRAY_COLS + col;
    if idx < count {
        TrayHit::App(idx)
    } else {
        TrayHit::None
    }
}

fn draw_drive_glyph(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, kind: DriveKind, col: [u8; 4]) {
    match kind {
        DriveKind::Fixed => {
            // Sleek SSD/HDD enclosure with activity LED
            stroke_rrect(dst, cw, ch, cx - 6.0, cy - 4.0, 12.0, 8.0, 2.2, 1.0, col);
            fill_rrect(dst, cw, ch, cx - 4.0, cy + 1.0, 4.5, 1.2, 0.6, col);
            fill_rrect(dst, cw, ch, cx + 2.5, cy + 0.5, 2.0, 2.0, 1.0, [72, 226, 146, 235]);
        }
        DriveKind::Removable => {
            // Crisp USB flash drive / pendrive silhouette
            stroke_rrect(dst, cw, ch, cx - 3.5, cy - 5.5, 7.0, 3.8, 0.8, 0.9, col);
            fill_rrect(dst, cw, ch, cx - 5.0, cy - 1.8, 10.0, 6.8, 2.0, col);
            fill_rrect(dst, cw, ch, cx - 1.8, cy - 4.2, 1.2, 1.4, 0.4, col);
            fill_rrect(dst, cw, ch, cx + 0.6, cy - 4.2, 1.2, 1.4, 0.4, col);
        }
        DriveKind::Optical => {
            draw_ring(dst, cw, ch, cx, cy, 5.2, 0.9, col);
            draw_ring(dst, cw, ch, cx, cy, 1.7, 0.8, col);
        }
        DriveKind::Network => {
            stroke_rrect(dst, cw, ch, cx - 5.5, cy - 4.5, 11.0, 6.5, 1.8, 0.95, col);
            draw_segment(dst, cw, ch, cx, cy + 2.2, cx, cy + 4.8, 0.9, col);
            draw_segment(dst, cw, ch, cx - 4.8, cy + 4.8, cx + 4.8, cy + 4.8, 0.9, col);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn render_tray_popup(
    dst: &mut [u8],
    cw: i32,
    ch: i32,
    drives: &[DriveInfo],
    drives_expanded: bool,
    entries: &[TrayEntry],
    hover: TrayHit,
    icons: &mut IconCache,
    text: &TextPainter,
) {
    let px = TRAY_PAD as f32;
    let py = TRAY_PAD as f32;
    let pw = (cw - TRAY_PAD * 2) as f32;
    let ph = (ch - TRAY_PAD * 2) as f32;

    blit_cached_liquid_glass_panel(&POPUP_GLASS_CACHE, dst, cw, ch, px, py, pw, ph, 16.0, 0.90);

    // 1. Top Drives & Storage strip (primary drives by default + persistent More / Less)
    let drives_h = tray_drives_block_h(drives, drives_expanded);
    let vis_drives = tray_visible_drive_count(drives, drives_expanded);
    if vis_drives > 0 {
        let hdr_y = TRAY_PAD + TRAY_INNER_PAD - 1;
        text.draw(
            dst,
            cw,
            ch,
            text.font_small_10,
            "Drives",
            (px + 10.0) as i32,
            hdr_y,
            [184, 196, 218, 210],
        );

        let has_more = drives.len() > tray_primary_drive_count(drives);
        if has_more {
            let mr = tray_more_btn_rect(cw);
            let m_hov = hover == TrayHit::DrivesMoreToggle;
            let m_bg = if drives_expanded {
                if m_hov { [46, 178, 128, 175] } else { [36, 152, 108, 130] }
            } else if m_hov {
                [255, 255, 255, 34]
            } else {
                [255, 255, 255, 16]
            };
            fill_rrect(dst, cw, ch, mr[0], mr[1], mr[2], mr[3], 7.0, m_bg);
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_small_10,
                if drives_expanded { "Less" } else { "More" },
                mr[0] + mr[2] * 0.5,
                mr[1] as i32 + 2,
                if drives_expanded { [238, 255, 246, 245] } else { [220, 228, 242, 225] },
            );
        }

        for (i, d) in drives.iter().take(vis_drives).enumerate() {
            let tr = tray_drive_tile_rect(cw, i, vis_drives);
            let hov = hover == TrayHit::Drive(i);
            let bg = if hov {
                [255, 255, 255, 34]
            } else if d.is_installer {
                [255, 178, 64, 24]
            } else {
                [255, 255, 255, 14]
            };
            fill_rrect(dst, cw, ch, tr[0], tr[1], tr[2], tr[3], 9.0, bg);
            let icon_col = match d.kind {
                DriveKind::Fixed => [162, 214, 255, 240],
                DriveKind::Removable => {
                    if d.is_installer {
                        [255, 198, 96, 250]
                    } else {
                        [112, 232, 178, 245]
                    }
                }
                DriveKind::Optical => [206, 186, 255, 235],
                DriveKind::Network => [146, 206, 255, 235],
            };
            draw_drive_glyph(dst, cw, ch, tr[0] + 15.0, tr[1] + 14.5, d.kind, icon_col);
            let ltr = format!("{}:", d.letter);
            text.draw(
                dst,
                cw,
                ch,
                text.font_semi_12,
                &ltr,
                (tr[0] + 27.0) as i32,
                (tr[1] + 6.5) as i32,
                [244, 247, 252, 245],
            );

            // Compact installer badge if removable/optical media looks bootable/installer
            if d.is_installer {
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    tr[0] + tr[2] - 18.0,
                    tr[1] + 2.0,
                    16.0,
                    10.0,
                    4.0,
                    [255, 168, 48, 210],
                );
                text.draw_centered(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    "IS",
                    tr[0] + tr[2] - 10.0,
                    (tr[1] + 1.0) as i32,
                    [28, 20, 8, 255],
                );
            }

            // Slim usage bar along bottom of drive tile
            let bar_x = tr[0] + 7.0;
            let bar_y = tr[1] + tr[3] - 6.0;
            let bar_w = tr[2] - 14.0;
            fill_rrect(dst, cw, ch, bar_x, bar_y, bar_w, 2.8, 1.4, [255, 255, 255, 24]);
            let frac = d.used_frac();
            if frac > 0.01 {
                let fill_col = if frac >= 0.92 {
                    [255, 88, 88, 255]
                } else if frac >= 0.80 {
                    [255, 186, 64, 255]
                } else if d.kind == DriveKind::Removable {
                    [62, 224, 152, 255]
                } else {
                    [48, 168, 255, 255]
                };
                fill_rrect(dst, cw, ch, bar_x, bar_y, (bar_w * frac).max(3.0), 2.8, 1.4, fill_col);
            }
        }

        // Subtle separator between Drives and Hidden Tray Apps
        let sep_y = (TRAY_PAD + TRAY_INNER_PAD + drives_h - 4) as f32;
        fill_rrect(dst, cw, ch, px + 10.0, sep_y, pw - 20.0, 1.0, 0.5, [255, 255, 255, 22]);
    }

    // 2. Hidden Tray Apps Grid
    let grid_y0 = TRAY_PAD + TRAY_INNER_PAD + drives_h;
    if entries.is_empty() {
        text.draw_centered(
            dst,
            cw,
            ch,
            text.font_small_10,
            "No hidden tray apps",
            px + pw * 0.5,
            grid_y0 + 14,
            [235, 235, 245, 165],
        );
    } else {
        let cols = entries.len().clamp(1, TRAY_COLS) as i32;
        let grid_w = cols * TRAY_CELL;
        let grid_x0 = (cw - grid_w) / 2;

        for (idx, entry) in entries.iter().enumerate() {
            let col = (idx % TRAY_COLS) as i32;
            let row = (idx / TRAY_COLS) as i32;
            let cx = (grid_x0 + col * TRAY_CELL) as f32;
            let cy = (grid_y0 + row * TRAY_CELL) as f32;

            if hover == TrayHit::App(idx) {
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    cx + 3.0,
                    cy + 3.0,
                    (TRAY_CELL - 6) as f32,
                    (TRAY_CELL - 6) as f32,
                    10.0,
                    [255, 255, 255, 34],
                );
            }

            let icon = entry.icon.as_ref().or_else(|| {
                icons.get_or_extract(&entry.exe_path, &entry.exe_path, null_mut())
            });
            if let Some(icon) = icon {
                blit_icon_scaled(dst, cw, ch, icon, cx + 9.0, cy + 9.0, 24.0);
            } else {
                fill_rrect(dst, cw, ch, cx + 9.0, cy + 9.0, 24.0, 24.0, 6.0, [120, 132, 150, 100]);
                if let Some(initial) = entry.name.chars().find(|c| c.is_alphanumeric()) {
                    let mut label = [0; 4];
                    text.draw_centered(
                        dst, cw, ch, text.font_small_10, initial.encode_utf8(&mut label),
                        cx + 21.0, (cy + 15.0) as i32, [245, 246, 250, 230],
                    );
                }
            }
        }
    }

    // 3. Footer tooltip bar (shows hovered drive full name/space, hovered tray app, or "Hidden Icons")
    let footer_y = py + ph - TRAY_FOOTER_H as f32;
    fill_rrect(
        dst,
        cw,
        ch,
        px + 10.0,
        footer_y,
        pw - 20.0,
        1.0,
        0.5,
        [255, 255, 255, 22],
    );
    let dyn_tip: String;
    let label = match hover {
        TrayHit::Drive(i) => {
            if let Some(d) = drives.get(i) {
                dyn_tip = d.tooltip_text();
                dyn_tip.as_str()
            } else {
                "Hidden Icons"
            }
        }
        TrayHit::DrivesMoreToggle => {
            if drives_expanded {
                "Show primary drives only"
            } else {
                "Show all drives & USB storage"
            }
        }
        TrayHit::App(i) => entries.get(i).map(|e| e.name.as_str()).unwrap_or("Hidden Icons"),
        TrayHit::None => "Hidden Icons",
    };
    text.draw_centered_clipped(
        dst,
        cw,
        ch,
        text.font_small_10,
        label,
        px + pw * 0.5,
        (footer_y + 6.0) as i32,
        (pw - 16.0).max(40.0) as i32,
        [235, 238, 246, 205],
    );
}

// ---------------------------------------------------------------- Liquid-Glass Battery & Power Popup

pub const POWER_W: i32 = 368;
pub const POWER_H: i32 = 324;
pub const POWER_PAD: i32 = 12;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PowerHit {
    None,
    Brightness,
    EnergySaver,
    NightLight,
    KeepAwake,
    Sleep,
    Lock,
    Hibernate,
    Restart,
    Shutdown,
    Settings,
}

fn power_brightness_card_rect() -> [f32; 4] {
    let px = POWER_PAD as f32;
    let py = POWER_PAD as f32;
    let pw = (POWER_W - POWER_PAD * 2) as f32;
    [px + 14.0, py + 98.0, pw - 28.0, 38.0]
}

fn power_brightness_track_rect() -> [f32; 4] {
    let c = power_brightness_card_rect();
    [c[0] + 38.0, c[1] + 15.0, c[2] - 84.0, 8.0]
}

fn power_quick_toggle_rects() -> [(PowerHit, [f32; 4]); 3] {
    let px = POWER_PAD as f32;
    let py = POWER_PAD as f32;
    let pw = (POWER_W - POWER_PAD * 2) as f32;
    let gap = 6.0;
    let w = (pw - 28.0 - gap * 2.0) / 3.0;
    let y = py + 144.0;
    let h = 40.0;
    [
        (PowerHit::EnergySaver, [px + 14.0, y, w, h]),
        (PowerHit::NightLight, [px + 14.0 + w + gap, y, w, h]),
        (PowerHit::KeepAwake, [px + 14.0 + (w + gap) * 2.0, y, w, h]),
    ]
}

/// Converts a popup-local X coordinate into a clamped 0..=100 brightness percentage.
pub fn brightness_pct_from_x(x: i32) -> u32 {
    let tr = power_brightness_track_rect();
    let t = ((x as f32 - tr[0]) / tr[2].max(1.0)).clamp(0.0, 1.0);
    (t * 100.0).round() as u32
}

fn power_tile_rects() -> [(PowerHit, [f32; 4]); 5] {
    let px = POWER_PAD as f32;
    let py = POWER_PAD as f32;
    let y = py + 194.0;
    let tile_w = 58.0;
    let tile_h = 56.0;
    let gap = 6.0;
    let start_x = px + 15.0; // 15 + 5*58 + 4*6 + 15 = 344 = POWER_W - 2*POWER_PAD
    let hits = [
        PowerHit::Sleep,
        PowerHit::Lock,
        PowerHit::Hibernate,
        PowerHit::Restart,
        PowerHit::Shutdown,
    ];
    let mut out = [(PowerHit::None, [0.0; 4]); 5];
    for (i, &h) in hits.iter().enumerate() {
        out[i] = (h, [start_x + i as f32 * (tile_w + gap), y, tile_w, tile_h]);
    }
    out
}

fn power_settings_rect() -> [f32; 4] {
    let px = POWER_PAD as f32;
    let py = POWER_PAD as f32;
    let pw = (POWER_W - POWER_PAD * 2) as f32;
    let ph = (POWER_H - POWER_PAD * 2) as f32;
    [px + 14.0, py + ph - 36.0, pw - 28.0, 26.0]
}

pub fn power_popup_hit_test(x: i32, y: i32) -> PowerHit {
    let fx = x as f32;
    let fy = y as f32;
    let bc = power_brightness_card_rect();
    if fx >= bc[0] && fx <= bc[0] + bc[2] && fy >= bc[1] && fy <= bc[1] + bc[3] {
        return PowerHit::Brightness;
    }
    for (hit, r) in power_quick_toggle_rects() {
        if fx >= r[0] && fx <= r[0] + r[2] && fy >= r[1] && fy <= r[1] + r[3] {
            return hit;
        }
    }
    for (hit, r) in power_tile_rects() {
        if fx >= r[0] && fx <= r[0] + r[2] && fy >= r[1] && fy <= r[1] + r[3] {
            return hit;
        }
    }
    let sr = power_settings_rect();
    if fx >= sr[0] && fx <= sr[0] + sr[2] && fy >= sr[1] && fy <= sr[1] + sr[3] {
        return PowerHit::Settings;
    }
    PowerHit::None
}

/// Exact analytical anti-aliased circular arc stroke (single-pass SDF, zero joint double-blending;
/// angles in radians, 0 = +X, PI/2 = +Y screen-down).
#[allow(clippy::too_many_arguments)]
fn draw_arc(
    dst: &mut [u8],
    cw: i32,
    ch: i32,
    cx: f32,
    cy: f32,
    radius: f32,
    thick: f32,
    a_start: f32,
    a_end: f32,
    rgba: [u8; 4],
) {
    if rgba[3] == 0 {
        return;
    }
    let (a0, a1) = if a_end >= a_start {
        (a_start, a_end)
    } else {
        (a_end, a_start)
    };
    let sweep = a1 - a0;
    if sweep <= 0.0 {
        return;
    }

    let s = render_scale();
    let pw = scale_px(cw);
    let ph = scale_px(ch);
    if pw <= 0 || ph <= 0 || dst.len() < (pw * ph * 4) as usize {
        return;
    }
    let cx = cx * s;
    let cy = cy * s;
    let radius = radius * s;
    let thick = thick * s;

    let pad = radius + thick + 1.5;
    let x0 = ((cx - pad).floor() as i32).max(0);
    let x1 = ((cx + pad).ceil() as i32).min(pw - 1);
    let y0 = ((cy - pad).floor() as i32).max(0);
    let y1 = ((cy + pad).ceil() as i32).min(ph - 1);
    if x0 > x1 || y0 > y1 {
        return;
    }

    let full_ring = sweep >= PI * 2.0 - 0.001;
    let mid = 0.5 * (a0 + a1);
    let half = 0.5 * sweep;
    let cm = mid.cos();
    let sm = mid.sin();
    let sc_x = half.cos();
    let sc_y = half.sin();
    let end_x = radius * sc_x;
    let end_y = radius * sc_y;

    let max_r = radius + thick + 0.9;
    let max_r2 = max_r * max_r;
    let min_r = (radius - thick - 0.9).max(0.0);
    let min_r2 = min_r * min_r;
    let fa = rgba[3] as f32 / 255.0;

    for py in y0..=y1 {
        let row = (py * pw * 4) as usize;
        let dy = py as f32 + 0.5 - cy;
        for px in x0..=x1 {
            let dx = px as f32 + 0.5 - cx;
            let r2 = dx * dx + dy * dy;
            if r2 > max_r2 || r2 < min_r2 {
                continue;
            }
            let d = if full_ring {
                (r2.sqrt() - radius).abs() - thick
            } else {
                let lx = dx * cm + dy * sm;
                let ly = (-dx * sm + dy * cm).abs();
                if ly * sc_x < lx * sc_y {
                    (r2.sqrt() - radius).abs() - thick
                } else {
                    let ex = lx - end_x;
                    let ey = ly - end_y;
                    (ex * ex + ey * ey).sqrt() - thick
                }
            };
            if d >= 0.9 {
                continue;
            }
            let cov = smoothstep(0.9, -0.9, d);
            let a = fa * cov;
            if a <= 0.003 {
                continue;
            }
            let au = (a * 255.0 + 0.5) as u8;
            blend_premul_pixel(
                dst,
                row + (px * 4) as usize,
                ((rgba[2] as f32 * a) + 0.5).min(au as f32) as u8,
                ((rgba[1] as f32 * a) + 0.5).min(au as f32) as u8,
                ((rgba[0] as f32 * a) + 0.5).min(au as f32) as u8,
                au,
            );
        }
    }
}

fn draw_sun_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    // Crisp central sun orb + 8 short radial rays
    fill_rrect(dst, cw, ch, cx - 3.2, cy - 3.2, 6.4, 6.4, 3.2, col);
    for i in 0..8 {
        let ang = (i as f32) * (PI * 0.25);
        let ca = ang.cos();
        let sa = ang.sin();
        draw_segment(
            dst,
            cw,
            ch,
            cx + ca * 5.0,
            cy + sa * 5.0,
            cx + ca * 6.8,
            cy + sa * 6.8,
            0.75,
            col,
        );
    }
}

fn draw_sleep_moon_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    let s = render_scale();
    let pw = scale_px(cw);
    let ph = scale_px(ch);
    if pw <= 0 || ph <= 0 || dst.len() < (pw * ph * 4) as usize {
        return;
    }
    let cx = cx * s;
    let cy = cy * s;
    let pad = 10.0 * s;
    let x0 = (cx - pad).floor() as i32;
    let x1 = (cx + pad).ceil() as i32;
    let y0 = (cy - pad).floor() as i32;
    let y1 = (cy + pad).ceil() as i32;
    let fa = col[3] as f32 / 255.0;
    for py in y0.max(0)..=y1.min(ph - 1) {
        let row = (py * pw * 4) as usize;
        let yf = py as f32 + 0.5;
        for px in x0.max(0)..=x1.min(pw - 1) {
            let xf = px as f32 + 0.5;
            let d_outer = ((xf - cx).powi(2) + (yf - cy).powi(2)).sqrt() - 6.8 * s;
            let d_cut =
                ((xf - (cx + 3.2 * s)).powi(2) + (yf - (cy - 2.4 * s)).powi(2)).sqrt() - 5.6 * s;
            let d = d_outer.max(-d_cut);
            if d >= 0.9 {
                continue;
            }
            let a = fa * smoothstep(0.9, -0.8, d);
            if a <= 0.004 {
                continue;
            }
            let au = (a * 255.0 + 0.5) as u8;
            blend_premul_pixel(
                dst,
                row + (px * 4) as usize,
                ((col[2] as f32 * a) + 0.5).min(au as f32) as u8,
                ((col[1] as f32 * a) + 0.5).min(au as f32) as u8,
                ((col[0] as f32 * a) + 0.5).min(au as f32) as u8,
                au,
            );
        }
    }
}

fn draw_lock_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    // Upper shackle arc
    draw_arc(dst, cw, ch, cx, cy - 2.2, 3.6, 0.85, -PI, 0.0, col);
    draw_segment(dst, cw, ch, cx - 3.6, cy - 2.2, cx - 3.6, cy + 0.2, 0.85, col);
    draw_segment(dst, cw, ch, cx + 3.6, cy - 2.2, cx + 3.6, cy + 0.2, 0.85, col);
    // Lock body
    fill_rrect(dst, cw, ch, cx - 5.6, cy - 0.2, 11.2, 8.0, 2.4, col);
    // Tiny dark keyhole dot
    fill_rrect(dst, cw, ch, cx - 1.1, cy + 2.4, 2.2, 2.8, 1.0, [20, 24, 32, 220]);
}

fn draw_hibernate_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    // Crisp ring + pause/save bars inside (deep-sleep / state-preserved symbol)
    draw_arc(dst, cw, ch, cx, cy, 6.8, 0.8, 0.0, PI * 2.0, col);
    draw_segment(dst, cw, ch, cx - 2.0, cy - 2.8, cx - 2.0, cy + 2.8, 0.9, col);
    draw_segment(dst, cw, ch, cx + 2.0, cy - 2.8, cx + 2.0, cy + 2.8, 0.9, col);
}

fn draw_restart_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    // Open circular arrow (290 deg sweep) + crisp arrowhead
    let r = 6.2;
    draw_arc(dst, cw, ch, cx, cy, r, 0.85, -0.55, PI * 1.48, col);
    let tip_x = cx + (-0.55f32).cos() * r;
    let tip_y = cy + (-0.55f32).sin() * r;
    draw_segment(dst, cw, ch, tip_x, tip_y, tip_x - 3.6, tip_y - 0.5, 0.85, col);
    draw_segment(dst, cw, ch, tip_x, tip_y, tip_x - 0.4, tip_y - 3.6, 0.85, col);
}

fn draw_power_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    // Classic power icon: open top circle + vertical top stem
    draw_arc(dst, cw, ch, cx, cy + 0.6, 6.2, 0.9, -1.02, PI + 1.02, col);
    draw_segment(dst, cw, ch, cx, cy - 6.8, cx, cy - 0.5, 0.95, col);
}

fn format_battery_eta(sys: &SysSnapshot) -> String {
    let pct = sys.battery_pct.unwrap_or(100);
    if sys.charging {
        if pct >= 100 {
            "Fully charged · AC power".to_string()
        } else {
            "Plugged in · Charging".to_string()
        }
    } else if let Some(secs) = sys.battery_life_secs {
        let mins = secs / 60;
        let h = mins / 60;
        let m = mins % 60;
        if h > 0 {
            format!("{h}h {m:02}m remaining")
        } else {
            format!("{}m remaining", mins.max(1))
        }
    } else {
        "Estimating time remaining...".to_string()
    }
}

pub unsafe fn render_power_popup(
    dst: &mut [u8],
    sys: &SysSnapshot,
    hover: PowerHit,
    confirm: Option<PowerHit>,
    keep_awake_active: bool,
    keep_awake_label: &str,
    text: &TextPainter,
) {
    let cw = POWER_W;
    let ch = POWER_H;

    let px = POWER_PAD as f32;
    let py = POWER_PAD as f32;
    let pw = (cw - POWER_PAD * 2) as f32;
    let ph = (ch - POWER_PAD * 2) as f32;

    // 1. Cached obsidian Liquid-Glass card with 135° prismatic specular rim
    blit_cached_liquid_glass_panel(&POPUP_GLASS_CACHE, dst, cw, ch, px, py, pw, ph, 20.0, 0.91);

    // 2. Top Smart Battery Hero Capsule
    let hx = px + 14.0;
    let hy = py + 14.0;
    let hw = pw - 28.0;
    let hh = 76.0;
    fill_rrect(dst, cw, ch, hx, hy, hw, hh, 14.0, [255, 255, 255, 16]);
    fill_rrect(dst, cw, ch, hx + 8.0, hy, hw - 16.0, 1.0, 0.5, [255, 255, 255, 44]);

    let pct = sys.battery_pct.unwrap_or(100);
    let accent = if sys.charging {
        [48, 209, 88, 255]
    } else if pct <= 20 {
        [255, 69, 58, 255]
    } else if pct <= 35 {
        [255, 179, 64, 255]
    } else {
        [52, 199, 89, 255]
    };

    // Big crisp percentage display
    let pct_str = format!("{pct}%");
    let (pw_txt, _) = text.measure(text.font_hero_26, &pct_str);
    text.draw(
        dst,
        cw,
        ch,
        text.font_hero_26,
        &pct_str,
        (hx + 14.0) as i32,
        (hy + 7.0) as i32,
        [248, 249, 252, 255],
    );

    // Status pill right next to the big percentage
    let (badge_txt, badge_bg, badge_fg) = if sys.charging {
        ("Charging", [48, 209, 88, 44], [116, 240, 146, 255])
    } else if sys.energy_saver {
        ("Energy Saver", [255, 179, 64, 44], [255, 208, 120, 255])
    } else {
        ("On Battery", [255, 255, 255, 22], [220, 226, 238, 225])
    };
    let (bw_badge, _) = text.measure(text.font_small_10, badge_txt);
    let bx = hx + 14.0 + pw_txt as f32 + 10.0;
    let by = hy + 13.0;
    let extra_bolt = if sys.charging { 12.0 } else { 0.0 };
    let bw_pill = bw_badge as f32 + 14.0 + extra_bolt;
    fill_rrect(dst, cw, ch, bx, by, bw_pill, 18.0, 9.0, badge_bg);
    if sys.charging {
        draw_bolt_icon(dst, cw, ch, bx + 9.0, by + 9.0, [255, 214, 10, 255]);
    }
    text.draw(
        dst,
        cw,
        ch,
        text.font_small_10,
        badge_txt,
        (bx + 7.0 + extra_bolt) as i32,
        (by + 3.0) as i32,
        badge_fg,
    );

    // Time remaining / status subline
    let eta = format_battery_eta(sys);
    text.draw(
        dst,
        cw,
        ch,
        text.font_reg_11,
        &eta,
        (hx + 14.0) as i32,
        (hy + 38.0) as i32,
        [225, 230, 242, 185],
    );

    // Full-width Liquid-Glass Charge Meter Bar with subtle quartile ticks
    let bar_x = hx + 14.0;
    let bar_y = hy + 59.0;
    let bar_w = hw - 28.0;
    let bar_h = 7.0;
    fill_rrect(dst, cw, ch, bar_x, bar_y, bar_w, bar_h, 3.5, [255, 255, 255, 28]);
    let fill_w = ((pct as f32 / 100.0) * bar_w).max(6.0);
    fill_rrect(dst, cw, ch, bar_x, bar_y, fill_w, bar_h, 3.5, accent);
    // Soft luminous top sheen on the charge bar
    fill_rrect(
        dst,
        cw,
        ch,
        bar_x + 2.0,
        bar_y + 1.0,
        (fill_w - 4.0).max(2.0),
        2.0,
        1.0,
        [255, 255, 255, 78],
    );
    // Subtle 25% / 50% / 75% divider ticks
    for &frac in &[0.25f32, 0.50, 0.75] {
        fill_rrect(dst, cw, ch, bar_x + bar_w * frac, bar_y, 1.0, bar_h, 0.0, [12, 14, 18, 95]);
    }

    // 2b. Liquid-Glass Screen Brightness Slider Capsule (click, drag, or scroll wheel!)
    let bc = power_brightness_card_rect();
    let b_hov = hover == PowerHit::Brightness;
    fill_rrect(
        dst,
        cw,
        ch,
        bc[0],
        bc[1],
        bc[2],
        bc[3],
        12.0,
        if b_hov { [255, 255, 255, 24] } else { [255, 255, 255, 16] },
    );
    fill_rrect(
        dst,
        cw,
        ch,
        bc[0] + 8.0,
        bc[1],
        bc[2] - 16.0,
        1.0,
        0.5,
        [255, 255, 255, if b_hov { 62 } else { 38 }],
    );

    let br_pct = sys.brightness_pct.unwrap_or(100).min(100);
    let sun_col = if b_hov {
        [255, 224, 122, 255]
    } else {
        [248, 224, 152, 235]
    };
    draw_sun_icon(dst, cw, ch, bc[0] + 19.0, bc[1] + bc[3] * 0.5, sun_col);

    let tr = power_brightness_track_rect();
    fill_rrect(dst, cw, ch, tr[0], tr[1], tr[2], tr[3], 4.0, [255, 255, 255, 32]);
    let bfill_w = ((br_pct as f32 / 100.0) * tr[2]).max(if br_pct > 0 { 6.0 } else { 0.0 });
    if bfill_w > 0.5 {
        fill_rrect(dst, cw, ch, tr[0], tr[1], bfill_w, tr[3], 4.0, [255, 214, 102, 245]);
        fill_rrect(
            dst,
            cw,
            ch,
            tr[0] + 2.0,
            tr[1] + 1.0,
            (bfill_w - 4.0).max(2.0),
            2.0,
            1.0,
            [255, 255, 255, 95],
        );
    }
    // Crisp circular white slider thumb knob
    let knob_cx = tr[0] + (br_pct as f32 / 100.0) * tr[2];
    let knob_cy = tr[1] + tr[3] * 0.5;
    let knob_r = if b_hov { 7.0 } else { 6.0 };
    fill_rrect(
        dst,
        cw,
        ch,
        knob_cx - knob_r - 1.0,
        knob_cy - knob_r,
        (knob_r + 1.0) * 2.0,
        (knob_r + 1.0) * 2.0,
        knob_r + 1.0,
        [0, 0, 0, 85],
    );
    fill_rrect(
        dst,
        cw,
        ch,
        knob_cx - knob_r,
        knob_cy - knob_r,
        knob_r * 2.0,
        knob_r * 2.0,
        knob_r,
        [252, 253, 255, 255],
    );

    let br_txt = format!("{br_pct}%");
    text.draw_centered(
        dst,
        cw,
        ch,
        text.font_small_10,
        &br_txt,
        bc[0] + bc[2] - 22.0,
        (bc[1] + 13.0) as i32,
        [236, 240, 248, 225],
    );

    // 2c. Energy Saver, Night Light & Keep Awake ("Caffeine") Quick Toggle Pills
    for (hit, r) in power_quick_toggle_rects() {
        let is_hov = hover == hit;
        let active = match hit {
            PowerHit::EnergySaver => sys.energy_saver,
            PowerHit::NightLight => sys.night_light,
            PowerHit::KeepAwake => keep_awake_active,
            _ => false,
        };
        let (bg, border, icon_col, label) = match hit {
            PowerHit::EnergySaver => (
                if active {
                    if is_hov { [48, 209, 88, 92] } else { [48, 209, 88, 68] }
                } else if is_hov {
                    [255, 255, 255, 28]
                } else {
                    [255, 255, 255, 16]
                },
                if active { [112, 242, 146, 130] } else { [255, 255, 255, if is_hov { 62 } else { 34 }] },
                if active { [130, 248, 160, 255] } else { [224, 232, 244, 225] },
                "Eco Saver",
            ),
            PowerHit::NightLight => (
                if active {
                    if is_hov { [255, 168, 52, 96] } else { [255, 159, 42, 72] }
                } else if is_hov {
                    [255, 255, 255, 28]
                } else {
                    [255, 255, 255, 16]
                },
                if active { [255, 212, 120, 140] } else { [255, 255, 255, if is_hov { 62 } else { 34 }] },
                if active { [255, 214, 108, 255] } else { [224, 232, 244, 225] },
                "Night Light",
            ),
            PowerHit::KeepAwake => (
                if active {
                    if is_hov { [255, 204, 48, 96] } else { [245, 186, 36, 72] }
                } else if is_hov {
                    [255, 255, 255, 28]
                } else {
                    [255, 255, 255, 16]
                },
                if active { [255, 226, 118, 145] } else { [255, 255, 255, if is_hov { 62 } else { 34 }] },
                if active { [255, 222, 96, 255] } else { [224, 232, 244, 225] },
                "Keep Awake",
            ),
            _ => ([255, 255, 255, 16], [255, 255, 255, 34], [235, 238, 245, 225], ""),
        };

        fill_rrect(dst, cw, ch, r[0], r[1], r[2], r[3], 11.0, bg);
        fill_rrect(dst, cw, ch, r[0] + 6.0, r[1], r[2] - 12.0, 1.0, 0.5, border);

        let icx = r[0] + 15.0;
        let icy = r[1] + r[3] * 0.5;
        match hit {
            PowerHit::EnergySaver => draw_energy_leaf_icon(dst, cw, ch, icx, icy, icon_col),
            PowerHit::NightLight => draw_night_light_icon(dst, cw, ch, icx, icy, icon_col),
            PowerHit::KeepAwake => draw_keep_awake_icon(dst, cw, ch, icx, icy, icon_col),
            _ => {}
        }

        text.draw_clipped(
            dst,
            cw,
            ch,
            text.font_small_10,
            label,
            (r[0] + 28.0) as i32,
            (r[1] + 8.0) as i32,
            (r[2] - 32.0) as i32,
            if active {
                [252, 253, 255, 255]
            } else {
                [232, 236, 246, 225]
            },
        );
        let st_txt = if hit == PowerHit::KeepAwake {
            keep_awake_label
        } else if active {
            "On"
        } else {
            "Off"
        };
        text.draw(
            dst,
            cw,
            ch,
            text.font_small_10,
            st_txt,
            (r[0] + 28.0) as i32,
            (r[1] + 22.0) as i32,
            if active { icon_col } else { [180, 188, 206, 175] },
        );
    }

    // 3. Five Smart Power Action Buttons in 1 Line: Sleep | Lock | Hibernate | Restart | Shutdown
    for (hit, r) in power_tile_rects() {
        let is_hov = hover == hit;
        let is_armed = confirm == Some(hit);

        let (bg, icon_col, label) = match hit {
            PowerHit::Sleep => (
                if is_hov { [126, 114, 255, 58] } else { [255, 255, 255, 16] },
                if is_hov { [186, 178, 255, 255] } else { [228, 232, 245, 230] },
                "Sleep",
            ),
            PowerHit::Lock => (
                if is_hov { [64, 156, 255, 58] } else { [255, 255, 255, 16] },
                if is_hov { [130, 198, 255, 255] } else { [228, 232, 245, 230] },
                "Lock",
            ),
            PowerHit::Hibernate => (
                if is_hov { [56, 200, 212, 58] } else { [255, 255, 255, 16] },
                if is_hov { [124, 234, 242, 255] } else { [228, 232, 245, 230] },
                "Hibernate",
            ),
            PowerHit::Restart => (
                if is_armed {
                    [255, 159, 10, 120]
                } else if is_hov {
                    [255, 179, 64, 58]
                } else {
                    [255, 255, 255, 16]
                },
                if is_armed || is_hov {
                    [255, 212, 110, 255]
                } else {
                    [228, 232, 245, 230]
                },
                if is_armed { "Sure?" } else { "Restart" },
            ),
            PowerHit::Shutdown => (
                if is_armed {
                    [255, 59, 48, 130]
                } else if is_hov {
                    [255, 69, 58, 62]
                } else {
                    [255, 255, 255, 16]
                },
                if is_armed || is_hov {
                    [255, 130, 122, 255]
                } else {
                    [228, 232, 245, 230]
                },
                if is_armed { "Sure?" } else { "Shut down" },
            ),
            _ => ([255, 255, 255, 16], [235, 238, 245, 225], ""),
        };

        fill_rrect(dst, cw, ch, r[0], r[1], r[2], r[3], 13.0, bg);
        if is_hov || is_armed {
            fill_rrect(
                dst,
                cw,
                ch,
                r[0] + 7.0,
                r[1],
                r[2] - 14.0,
                1.0,
                0.5,
                [255, 255, 255, 68],
            );
        }

        let icx = r[0] + r[2] * 0.5;
        let icy = r[1] + 22.0;
        match hit {
            PowerHit::Sleep => draw_sleep_moon_icon(dst, cw, ch, icx, icy, icon_col),
            PowerHit::Lock => draw_lock_icon(dst, cw, ch, icx, icy, icon_col),
            PowerHit::Hibernate => draw_hibernate_icon(dst, cw, ch, icx, icy, icon_col),
            PowerHit::Restart => draw_restart_icon(dst, cw, ch, icx, icy, icon_col),
            PowerHit::Shutdown => draw_power_icon(dst, cw, ch, icx, icy, icon_col),
            _ => {}
        }

        text.draw_centered(
            dst,
            cw,
            ch,
            text.font_small_10,
            label,
            icx,
            (r[1] + 38.0) as i32,
            if is_armed {
                [255, 255, 255, 255]
            } else {
                [230, 234, 245, 215]
            },
        );
    }

    // 4. Footer Link: Power & Battery Settings ›
    let sr = power_settings_rect();
    fill_rrect(
        dst,
        cw,
        ch,
        sr[0],
        sr[1] - 7.0,
        sr[2],
        1.0,
        0.5,
        [255, 255, 255, 22],
    );
    fill_rrect(
        dst,
        cw,
        ch,
        sr[0],
        sr[1],
        sr[2],
        sr[3],
        9.0,
        if hover == PowerHit::Settings {
            [255, 255, 255, 28]
        } else {
            [255, 255, 255, 10]
        },
    );
    text.draw(
        dst,
        cw,
        ch,
        text.font_reg_11,
        "Power & Battery Settings",
        (sr[0] + 10.0) as i32,
        (sr[1] + 6.0) as i32,
        [232, 236, 246, 225],
    );
    // Right-pointing subtle chevron `›`
    let chx = sr[0] + sr[2] - 13.0;
    let chy = sr[1] + sr[3] * 0.5;
    draw_segment(dst, cw, ch, chx - 2.2, chy - 3.4, chx + 1.6, chy, 0.75, [220, 226, 240, 175]);
    draw_segment(dst, cw, ch, chx + 1.6, chy, chx - 2.2, chy + 3.4, 0.75, [220, 226, 240, 175]);
}

// ---------------------------------------------------------------- Liquid-Glass Multi-Window Picker Popup

pub const WINLIST_W: i32 = 324;
pub const WINLIST_PAD: i32 = 12;
pub const WINLIST_HEADER_H: i32 = 36;
pub const WINLIST_ROW_H: i32 = 34;
pub const WINLIST_FOOTER_H: i32 = 38;
pub const WINLIST_MAX_ROWS: usize = 8;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum WinListHit {
    None,
    Row(usize),
    CloseRow(usize),
    NewWindow,
    CloseAll,
}

pub fn winlist_popup_size(count: usize) -> (i32, i32) {
    let rows = count.clamp(1, WINLIST_MAX_ROWS) as i32;
    let inner_h = WINLIST_HEADER_H + rows * WINLIST_ROW_H + 8 + WINLIST_FOOTER_H;
    (WINLIST_W, inner_h + WINLIST_PAD * 2)
}

fn winlist_footer_rects(ch: i32) -> ([f32; 4], [f32; 4]) {
    let px = WINLIST_PAD as f32;
    let pw = (WINLIST_W - WINLIST_PAD * 2) as f32;
    let y = (ch - WINLIST_PAD) as f32 - 31.0;
    let new_r = [px + 12.0, y, 106.0, 23.0];
    let close_r = [px + pw - 88.0, y, 76.0, 23.0];
    (new_r, close_r)
}

pub fn winlist_popup_hit_test(x: i32, y: i32, count: usize) -> WinListHit {
    let visible = count.min(WINLIST_MAX_ROWS);
    let (cw, ch) = winlist_popup_size(count);
    let fx = x as f32;
    let fy = y as f32;
    let px = WINLIST_PAD as f32;
    let py = WINLIST_PAD as f32;
    let pw = (cw - WINLIST_PAD * 2) as f32;

    // Footer buttons
    let (new_r, close_r) = winlist_footer_rects(ch);
    if fx >= new_r[0] && fx <= new_r[0] + new_r[2] && fy >= new_r[1] && fy <= new_r[1] + new_r[3] {
        return WinListHit::NewWindow;
    }
    if fx >= close_r[0]
        && fx <= close_r[0] + close_r[2]
        && fy >= close_r[1]
        && fy <= close_r[1] + close_r[3]
    {
        return WinListHit::CloseAll;
    }

    // Window rows
    let rows_y0 = py + WINLIST_HEADER_H as f32 + 2.0;
    let rows_h = (visible as i32 * WINLIST_ROW_H) as f32;
    if fy >= rows_y0 && fy < rows_y0 + rows_h && fx >= px + 10.0 && fx <= px + pw - 10.0 {
        let idx = ((fy - rows_y0) / WINLIST_ROW_H as f32) as usize;
        if idx < visible {
            let close_x0 = px + pw - 36.0;
            if fx >= close_x0 {
                return WinListHit::CloseRow(idx);
            }
            return WinListHit::Row(idx);
        }
    }
    WinListHit::None
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn render_winlist_popup(
    dst: &mut [u8],
    cw: i32,
    ch: i32,
    app_label: &str,
    app_key: &str,
    launch_path: &str,
    windows: &[WindowEntry],
    hover: WinListHit,
    ole_drag_hover: Option<(usize, f32)>,
    icons: &mut IconCache,
    text: &TextPainter,
) {
    let px = WINLIST_PAD as f32;
    let py = WINLIST_PAD as f32;
    let pw = (cw - WINLIST_PAD * 2) as f32;
    let ph = (ch - WINLIST_PAD * 2) as f32;

    // 1. Smooth cached Liquid-Glass card
    blit_cached_liquid_glass_panel(&POPUP_GLASS_CACHE, dst, cw, ch, px, py, pw, ph, 18.0, 0.92);

    // 2. Header: App icon + App name + window count pill
    let first_hwnd = windows.first().map(|w| w.hwnd).unwrap_or(null_mut());
    if let Some(icon) = icons.get_or_extract(app_key, launch_path, first_hwnd) {
        blit_icon_scaled(dst, cw, ch, icon, px + 13.0, py + 10.0, 18.0);
    } else {
        fill_rrect(dst, cw, ch, px + 13.0, py + 10.0, 18.0, 18.0, 5.0, [90, 140, 220, 210]);
    }
    text.draw_clipped(
        dst,
        cw,
        ch,
        text.font_semi_12,
        app_label,
        (px + 38.0) as i32,
        (py + 11.0) as i32,
        (pw - 86.0) as i32,
        [244, 246, 250, 245],
    );

    let cnt_str = format!("{}", windows.len());
    let (cw_cnt, _) = text.measure(text.font_small_10, &cnt_str);
    let badge_w = (cw_cnt as f32 + 12.0).max(20.0);
    let badge_x = px + pw - 13.0 - badge_w;
    fill_rrect(dst, cw, ch, badge_x, py + 10.0, badge_w, 17.0, 8.5, [10, 132, 255, 62]);
    text.draw_centered(
        dst,
        cw,
        ch,
        text.font_small_10,
        &cnt_str,
        badge_x + badge_w * 0.5,
        (py + 12.0) as i32,
        [150, 206, 255, 255],
    );

    // Subtle header hairline divider
    fill_rrect(
        dst,
        cw,
        ch,
        px + 12.0,
        py + WINLIST_HEADER_H as f32 - 1.0,
        pw - 24.0,
        1.0,
        0.5,
        [255, 255, 255, 22],
    );

    // 3. Window list rows
    let rows_y0 = py + WINLIST_HEADER_H as f32 + 2.0;
    for (idx, w) in windows.iter().take(WINLIST_MAX_ROWS).enumerate() {
        let ry = rows_y0 + (idx as i32 * WINLIST_ROW_H) as f32;
        let rx = px + 10.0;
        let rw = pw - 20.0;
        let rh = (WINLIST_ROW_H - 4) as f32;
        let row_hov = matches!(hover, WinListHit::Row(i) | WinListHit::CloseRow(i) if i == idx);
        let close_hov = hover == WinListHit::CloseRow(idx);

        let drag_prog = match ole_drag_hover {
            Some((di, p)) if di == idx => Some(p.clamp(0.0, 1.0)),
            _ => None,
        };
        if drag_prog.is_some() {
            fill_rrect(dst, cw, ch, rx, ry, rw, rh, 9.0, [10, 142, 255, 96]);
        } else if w.active {
            fill_rrect(
                dst,
                cw,
                ch,
                rx,
                ry,
                rw,
                rh,
                9.0,
                if row_hov { [10, 132, 255, 84] } else { [10, 132, 255, 56] },
            );
        } else if row_hov {
            fill_rrect(dst, cw, ch, rx, ry, rw, rh, 9.0, [255, 255, 255, 28]);
        }
        if let Some(prog) = drag_prog {
            let bw = rw - 14.0;
            fill_rrect(dst, cw, ch, rx + 7.0, ry + rh - 3.5, bw, 2.5, 1.25, [255, 255, 255, 34]);
            fill_rrect(
                dst,
                cw,
                ch,
                rx + 7.0,
                ry + rh - 3.5,
                (bw * prog).max(4.0),
                2.5,
                1.25,
                [96, 218, 255, 255],
            );
        }

        // Status dot (blue = active, soft white = open, dim = minimized)
        let dot_col = if w.active {
            [70, 172, 255, 255]
        } else if w.minimized {
            [180, 188, 204, 110]
        } else {
            [232, 236, 246, 200]
        };
        fill_rrect(dst, cw, ch, rx + 9.0, ry + rh * 0.5 - 2.5, 5.0, 5.0, 2.5, dot_col);

        // Window title (ellipsis-clipped so long RDP hostnames / URLs look clean)
        let text_max_w = if row_hov { (rw - 52.0) as i32 } else { (rw - 30.0) as i32 };
        let text_col = if w.minimized && !row_hov {
            [210, 215, 228, 170]
        } else {
            [244, 246, 252, 248]
        };
        text.draw_clipped(
            dst,
            cw,
            ch,
            text.font_reg_11,
            &w.title,
            (rx + 21.0) as i32,
            (ry + 8.0) as i32,
            text_max_w.max(40),
            text_col,
        );

        // Quick `×` close button on right when hovered
        if row_hov {
            let bx = rx + rw - 24.0;
            let by = ry + (rh - 20.0) * 0.5;
            fill_rrect(
                dst,
                cw,
                ch,
                bx,
                by,
                20.0,
                20.0,
                6.0,
                if close_hov { [255, 69, 58, 175] } else { [255, 255, 255, 24] },
            );
            let xcx = bx + 10.0;
            let xcy = by + 10.0;
            let xcol = if close_hov {
                [255, 255, 255, 255]
            } else {
                [230, 234, 245, 215]
            };
            draw_segment(dst, cw, ch, xcx - 3.2, xcy - 3.2, xcx + 3.2, xcy + 3.2, 0.8, xcol);
            draw_segment(dst, cw, ch, xcx + 3.2, xcy - 3.2, xcx - 3.2, xcy + 3.2, 0.8, xcol);
        }
    }

    // 4. Footer: + New Window & Close All
    let (new_r, close_r) = winlist_footer_rects(ch);
    fill_rrect(
        dst,
        cw,
        ch,
        px + 12.0,
        new_r[1] - 6.0,
        pw - 24.0,
        1.0,
        0.5,
        [255, 255, 255, 22],
    );

    fill_rrect(
        dst,
        cw,
        ch,
        new_r[0],
        new_r[1],
        new_r[2],
        new_r[3],
        8.0,
        if hover == WinListHit::NewWindow {
            [255, 255, 255, 34]
        } else {
            [255, 255, 255, 14]
        },
    );
    text.draw_centered(
        dst,
        cw,
        ch,
        text.font_small_10,
        "+ New Window",
        new_r[0] + new_r[2] * 0.5,
        (new_r[1] + 5.0) as i32,
        [236, 240, 248, 232],
    );

    fill_rrect(
        dst,
        cw,
        ch,
        close_r[0],
        close_r[1],
        close_r[2],
        close_r[3],
        8.0,
        if hover == WinListHit::CloseAll {
            [255, 69, 58, 120]
        } else {
            [255, 255, 255, 14]
        },
    );
    text.draw_centered(
        dst,
        cw,
        ch,
        text.font_small_10,
        "Close All",
        close_r[0] + close_r[2] * 0.5,
        (close_r[1] + 5.0) as i32,
        if hover == WinListHit::CloseAll {
            [255, 225, 220, 255]
        } else {
            [236, 240, 248, 220]
        },
    );
}

// ---------------------------------------------------------------- Live Single-Window Preview Header Bar

pub const PREVIEW_HEADER_H: i32 = 30;

fn preview_close_rect(cw: i32) -> [f32; 4] {
    [(cw - 26).max(4) as f32, 4.0, 22.0, 22.0]
}

pub fn preview_close_hit(x: i32, y: i32, cw: i32) -> bool {
    let r = preview_close_rect(cw);
    let fx = x as f32;
    let fy = y as f32;
    fx >= r[0] && fx <= r[0] + r[2] && fy >= r[1] && fy <= r[1] + r[3]
}

/// Renders the crisp top header bar (`cw x PREVIEW_HEADER_H`, opaque BGR `#16181E`)
/// for the single-window live GPU preview: `[app icon] [window title] [× close]`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn render_preview_header(
    dst: &mut [u8],
    cw: i32,
    ch: i32,
    title: &str,
    app_key: &str,
    launch_path: &str,
    hwnd: windows_sys::Win32::Foundation::HWND,
    close_hovered: bool,
    icons: &mut IconCache,
    text: &TextPainter,
) {
    // Opaque obsidian #16181E background (BGRA: 0x1E, 0x18, 0x16, 0xFF)
    for px in dst.chunks_exact_mut(4) {
        px[0] = 0x1E;
        px[1] = 0x18;
        px[2] = 0x16;
        px[3] = 0xFF;
    }

    // Left: 16x16 app icon
    if let Some(icon) = icons.get_or_extract(app_key, launch_path, hwnd) {
        blit_icon_scaled(dst, cw, ch, icon, 8.0, 7.0, 16.0);
    } else {
        fill_rrect(dst, cw, ch, 8.0, 7.0, 16.0, 16.0, 4.0, [90, 140, 220, 210]);
    }

    // Center: crisp ellipsis-clipped window title
    let max_title_w = (cw - 62).max(40);
    text.draw_clipped(
        dst,
        cw,
        ch,
        text.font_reg_11,
        title,
        30,
        8,
        max_title_w,
        [242, 245, 252, 245],
    );

    // Top-right-most: sleek `×` close button (turns vivid crimson on hover!)
    let cr = preview_close_rect(cw);
    fill_rrect(
        dst,
        cw,
        ch,
        cr[0],
        cr[1],
        cr[2],
        cr[3],
        6.0,
        if close_hovered {
            [232, 56, 48, 235]
        } else {
            [255, 255, 255, 22]
        },
    );
    let xcx = cr[0] + cr[2] * 0.5;
    let xcy = cr[1] + cr[3] * 0.5;
    let xcol = if close_hovered {
        [255, 255, 255, 255]
    } else {
        [228, 232, 244, 220]
    };
    draw_segment(dst, cw, ch, xcx - 3.6, xcy - 3.6, xcx + 3.6, xcy + 3.6, 0.85, xcol);
    draw_segment(dst, cw, ch, xcx + 3.6, xcy - 3.6, xcx - 3.6, xcy + 3.6, 0.85, xcol);
}

// ---------------------------------------------------------------- Liquid-Glass Quick Control Center Popup

pub const CTRL_W: i32 = 356;
pub const CTRL_PAD: i32 = 12;
pub const CTRL_H_COMPACT: i32 = 198;
pub const CTRL_H_EXPANDED: i32 = 358;
pub const CTRL_H_SUBPAGE: i32 = 358;
pub const CTRL_SUB_MAX_ROWS: usize = 5;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ControlPage {
    Main,
    Wifi,
    Bluetooth,
    SpeedTest,
    Audio,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ControlHit {
    None,
    WifiToggle,
    WifiSub,
    BtToggle,
    BtSub,
    More,
    Airplane,
    Accessibility,
    LiveCaptions,
    Hotspot,
    NearbyShare,
    Cast,
    Project,
    VolMute,
    VolSlider,
    VolMixer,
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    SpeedTest,
    Settings,
    // Inline Wi-Fi / Bluetooth / Speed Test / Audio Mixer Sub-Page hits
    SubBack,
    SubRefresh,
    SubToggle,
    SubItem(usize),
    SubMoreSettings,
    WifiPwConnect,
    WifiPwCancel,
    SpeedAction,
    AudioMicMute,
    AudioOutput(usize),
    AudioAppMute(usize),
    AudioAppSlider(usize),
}

const CTRL_MEDIA_EXTRA_H: i32 = 64;

pub fn control_popup_size(page: ControlPage, expanded: bool, has_media: bool) -> (i32, i32) {
    match page {
        ControlPage::Main => {
            let base = if expanded {
                CTRL_H_EXPANDED
            } else {
                CTRL_H_COMPACT
            };
            (CTRL_W, base + if has_media { CTRL_MEDIA_EXTRA_H } else { 0 })
        }
        ControlPage::Wifi | ControlPage::Bluetooth | ControlPage::SpeedTest | ControlPage::Audio => {
            (CTRL_W, CTRL_H_SUBPAGE)
        }
    }
}

fn ctrl_wifi_rects() -> ([f32; 4], [f32; 4], [f32; 4]) {
    let px = CTRL_PAD as f32;
    let py = CTRL_PAD as f32;
    let full = [px + 14.0, py + 14.0, 114.0, 58.0];
    let left = [full[0], full[1], 78.0, full[3]];
    let right = [full[0] + 78.0, full[1], full[2] - 78.0, full[3]];
    (full, left, right)
}

fn ctrl_bt_rects() -> ([f32; 4], [f32; 4], [f32; 4]) {
    let px = CTRL_PAD as f32;
    let py = CTRL_PAD as f32;
    let full = [px + 14.0 + 114.0 + 7.0, py + 14.0, 110.0, 58.0];
    let left = [full[0], full[1], 74.0, full[3]];
    let right = [full[0] + 74.0, full[1], full[2] - 74.0, full[3]];
    (full, left, right)
}

fn ctrl_more_rect() -> [f32; 4] {
    let px = CTRL_PAD as f32;
    let py = CTRL_PAD as f32;
    // 114 + 7 + 110 + 7 + 66 = 304
    [px + 14.0 + 114.0 + 7.0 + 110.0 + 7.0, py + 14.0, 66.0, 58.0]
}

fn ctrl_sub_back_rect() -> [f32; 4] {
    let px = CTRL_PAD as f32;
    let py = CTRL_PAD as f32;
    [px + 12.0, py + 12.0, 30.0, 28.0]
}

fn ctrl_sub_speed_rect() -> [f32; 4] {
    let px = CTRL_PAD as f32;
    let py = CTRL_PAD as f32;
    let pw = (CTRL_W - CTRL_PAD * 2) as f32;
    [px + pw - 130.0, py + 12.0, 28.0, 28.0]
}

fn ctrl_sub_refresh_rect() -> [f32; 4] {
    let px = CTRL_PAD as f32;
    let py = CTRL_PAD as f32;
    let pw = (CTRL_W - CTRL_PAD * 2) as f32;
    [px + pw - 96.0, py + 12.0, 28.0, 28.0]
}

fn ctrl_speed_action_rect() -> [f32; 4] {
    let px = CTRL_PAD as f32;
    let py = CTRL_PAD as f32;
    let pw = (CTRL_W - CTRL_PAD * 2) as f32;
    [px + pw - 78.0, py + 13.0, 64.0, 26.0]
}

fn ctrl_sub_toggle_rect() -> [f32; 4] {
    let px = CTRL_PAD as f32;
    let py = CTRL_PAD as f32;
    let pw = (CTRL_W - CTRL_PAD * 2) as f32;
    [px + pw - 60.0, py + 14.0, 44.0, 24.0]
}

fn ctrl_sub_off_cta_rect() -> [f32; 4] {
    let px = CTRL_PAD as f32;
    let py = CTRL_PAD as f32;
    let pw = (CTRL_W - CTRL_PAD * 2) as f32;
    [px + (pw - 138.0) * 0.5, py + 186.0, 138.0, 32.0]
}

fn ctrl_sub_row_rect(vis_idx: usize) -> [f32; 4] {
    let px = CTRL_PAD as f32;
    let py = CTRL_PAD as f32;
    let pw = (CTRL_W - CTRL_PAD * 2) as f32;
    [px + 14.0, py + 52.0 + vis_idx as f32 * 48.0, pw - 28.0, 44.0]
}

fn ctrl_sub_more_rect() -> [f32; 4] {
    let px = CTRL_PAD as f32;
    let py = CTRL_PAD as f32;
    let pw = (CTRL_W - CTRL_PAD * 2) as f32;
    let ph = (CTRL_H_SUBPAGE - CTRL_PAD * 2) as f32;
    [px + 14.0, py + ph - 36.0, pw - 28.0, 26.0]
}

fn ctrl_wifi_pw_buttons() -> ([f32; 4], [f32; 4]) {
    let px = CTRL_PAD as f32;
    let py = CTRL_PAD as f32;
    let pw = (CTRL_W - CTRL_PAD * 2) as f32;
    let w = (pw - 44.0) * 0.5;
    let y = py + 182.0;
    (
        [px + 18.0, y, w, 34.0],             // Connect
        [px + 18.0 + w + 8.0, y, w, 34.0],   // Cancel
    )
}

fn ctrl_drawer_rects() -> [(ControlHit, [f32; 4]); 7] {
    let px = CTRL_PAD as f32;
    let py = CTRL_PAD as f32;
    let x0 = px + 14.0;
    let y0 = py + 82.0;
    let gap = 6.0;
    let tw = (304.0 - gap * 2.0) / 3.0; // ~97.33
    let th = 46.0;
    [
        (ControlHit::Airplane, [x0, y0, tw, th]),
        (ControlHit::Accessibility, [x0 + tw + gap, y0, tw, th]),
        (ControlHit::LiveCaptions, [x0 + (tw + gap) * 2.0, y0, tw, th]),
        (ControlHit::Hotspot, [x0, y0 + th + gap, tw, th]),
        (ControlHit::NearbyShare, [x0 + tw + gap, y0 + th + gap, tw, th]),
        (ControlHit::Cast, [x0 + (tw + gap) * 2.0, y0 + th + gap, tw, th]),
        // Row 3: sleek full-width Project display pill
        (ControlHit::Project, [x0, y0 + (th + gap) * 2.0, 304.0, 38.0]),
    ]
}

fn ctrl_media_card_rect(expanded: bool) -> [f32; 4] {
    let px = CTRL_PAD as f32;
    let py = CTRL_PAD as f32;
    let y = if expanded { py + 242.0 } else { py + 82.0 };
    [px + 14.0, y, 304.0, 56.0]
}

fn ctrl_media_btn_rects(expanded: bool) -> ([f32; 4], [f32; 4], [f32; 4]) {
    let c = ctrl_media_card_rect(expanded);
    let y = c[1] + 14.0;
    let x_next = c[0] + c[2] - 34.0;
    let x_play = x_next - 32.0;
    let x_prev = x_play - 30.0;
    (
        [x_prev, y, 26.0, 28.0],
        [x_play, y, 28.0, 28.0],
        [x_next, y, 26.0, 28.0],
    )
}

fn ctrl_vol_card_rect(expanded: bool, has_media: bool) -> [f32; 4] {
    let px = CTRL_PAD as f32;
    let py = CTRL_PAD as f32;
    let base_y = if expanded { py + 242.0 } else { py + 82.0 };
    let y = base_y + if has_media { CTRL_MEDIA_EXTRA_H as f32 } else { 0.0 };
    [px + 14.0, y, 304.0, 46.0]
}

fn ctrl_vol_mute_rect(expanded: bool, has_media: bool) -> [f32; 4] {
    let c = ctrl_vol_card_rect(expanded, has_media);
    [c[0] + 4.0, c[1] + 5.0, 34.0, c[3] - 10.0]
}

fn ctrl_vol_mixer_rect(expanded: bool, has_media: bool) -> [f32; 4] {
    let c = ctrl_vol_card_rect(expanded, has_media);
    [c[0] + c[2] - 42.0, c[1] + 5.0, 38.0, c[3] - 10.0]
}

fn ctrl_vol_track_rect(expanded: bool, has_media: bool) -> [f32; 4] {
    let c = ctrl_vol_card_rect(expanded, has_media);
    [c[0] + 46.0, c[1] + 19.0, c[2] - 98.0, 8.0]
}

fn ctrl_main_speed_rect(expanded: bool, has_media: bool) -> [f32; 4] {
    let (_, ch) = control_popup_size(ControlPage::Main, expanded, has_media);
    let px = CTRL_PAD as f32;
    let pw = (CTRL_W - CTRL_PAD * 2) as f32;
    let py = CTRL_PAD as f32;
    let ph = (ch - CTRL_PAD * 2) as f32;
    [px + pw - 78.0, py + ph - 36.0, 30.0, 28.0]
}

fn ctrl_settings_rect(expanded: bool, has_media: bool) -> [f32; 4] {
    let (_, ch) = control_popup_size(ControlPage::Main, expanded, has_media);
    let px = CTRL_PAD as f32;
    let pw = (CTRL_W - CTRL_PAD * 2) as f32;
    let py = CTRL_PAD as f32;
    let ph = (ch - CTRL_PAD * 2) as f32;
    [px + pw - 42.0, py + ph - 36.0, 30.0, 28.0]
}

pub fn control_volume_pct_from_x(x: i32, expanded: bool, has_media: bool) -> u32 {
    let tr = ctrl_vol_track_rect(expanded, has_media);
    let t = ((x as f32 - tr[0]) / tr[2].max(1.0)).clamp(0.0, 1.0);
    (t * 100.0).round() as u32
}

fn ctrl_audio_mic_rect() -> [f32; 4] {
    let px = CTRL_PAD as f32;
    let py = CTRL_PAD as f32;
    let pw = (CTRL_W - CTRL_PAD * 2) as f32;
    [px + pw - 96.0, py + 13.0, 82.0, 26.0]
}

fn ctrl_audio_out_row_rect(i: usize) -> [f32; 4] {
    let px = CTRL_PAD as f32;
    let py = CTRL_PAD as f32;
    let pw = (CTRL_W - CTRL_PAD * 2) as f32;
    [px + 14.0, py + 66.0 + (i as f32) * 30.0, pw - 28.0, 27.0]
}

fn ctrl_audio_app_row_rect(i: usize, out_rows: usize) -> [f32; 4] {
    let px = CTRL_PAD as f32;
    let py = CTRL_PAD as f32;
    let pw = (CTRL_W - CTRL_PAD * 2) as f32;
    let base_y = py + 66.0 + (out_rows.clamp(1, 3) as f32) * 30.0 + 20.0;
    [px + 14.0, base_y + (i as f32) * 38.0, pw - 28.0, 34.0]
}

fn ctrl_audio_app_mute_rect(row: [f32; 4]) -> [f32; 4] {
    [row[0] + 4.0, row[1] + 12.0, 24.0, 20.0]
}

fn ctrl_audio_app_track_rect(row: [f32; 4]) -> [f32; 4] {
    [row[0] + 32.0, row[1] + 20.0, row[2] - 74.0, 6.0]
}

pub fn audio_app_pct_from_x(x: i32) -> u32 {
    let dummy_row = [CTRL_PAD as f32 + 14.0, 0.0, (CTRL_W - CTRL_PAD * 2) as f32 - 28.0, 34.0];
    let tr = ctrl_audio_app_track_rect(dummy_row);
    let t = ((x as f32 - tr[0]) / tr[2].max(1.0)).clamp(0.0, 1.0);
    (t * 100.0).round() as u32
}

#[allow(clippy::too_many_arguments)]
pub fn control_popup_hit_test(
    x: i32,
    y: i32,
    page: ControlPage,
    expanded: bool,
    has_media: bool,
    radio_on: bool,
    item_count: usize,
    scroll: usize,
    wifi_pw_active: bool,
    audio_out_count: usize,
    audio_app_count: usize,
) -> ControlHit {
    let fx = x as f32;
    let fy = y as f32;
    let in_r = |r: [f32; 4]| fx >= r[0] && fx <= r[0] + r[2] && fy >= r[1] && fy <= r[1] + r[3];

    if page == ControlPage::Audio {
        if in_r(ctrl_sub_back_rect()) {
            return ControlHit::SubBack;
        }
        if in_r(ctrl_audio_mic_rect()) {
            return ControlHit::AudioMicMute;
        }
        if in_r(ctrl_sub_more_rect()) {
            return ControlHit::SubMoreSettings;
        }
        let n_out = audio_out_count.min(3);
        for i in 0..n_out {
            if in_r(ctrl_audio_out_row_rect(i)) {
                return ControlHit::AudioOutput(i);
            }
        }
        let max_apps = if n_out <= 2 { 4 } else { 3 };
        let n_app = audio_app_count.min(max_apps);
        for i in 0..n_app {
            let row = ctrl_audio_app_row_rect(i, n_out);
            if in_r(row) {
                if in_r(ctrl_audio_app_mute_rect(row)) {
                    return ControlHit::AudioAppMute(i);
                }
                return ControlHit::AudioAppSlider(i);
            }
        }
        return ControlHit::None;
    }

    if page == ControlPage::SpeedTest {
        if in_r(ctrl_sub_back_rect()) {
            return ControlHit::SubBack;
        }
        if in_r(ctrl_speed_action_rect()) {
            return ControlHit::SpeedAction;
        }
        return ControlHit::None;
    }

    if page != ControlPage::Main {
        if in_r(ctrl_sub_back_rect()) {
            return ControlHit::SubBack;
        }
        if page == ControlPage::Wifi && in_r(ctrl_sub_speed_rect()) {
            return ControlHit::SpeedTest;
        }
        if in_r(ctrl_sub_refresh_rect()) {
            return ControlHit::SubRefresh;
        }
        if in_r(ctrl_sub_toggle_rect()) {
            return ControlHit::SubToggle;
        }
        if in_r(ctrl_sub_more_rect()) {
            return ControlHit::SubMoreSettings;
        }
        if page == ControlPage::Wifi && wifi_pw_active {
            let (conn_r, canc_r) = ctrl_wifi_pw_buttons();
            if in_r(conn_r) {
                return ControlHit::WifiPwConnect;
            }
            if in_r(canc_r) {
                return ControlHit::WifiPwCancel;
            }
            return ControlHit::None;
        }
        if !radio_on {
            if in_r(ctrl_sub_off_cta_rect()) {
                return ControlHit::SubToggle;
            }
            return ControlHit::None;
        }
        let visible = item_count.saturating_sub(scroll).min(CTRL_SUB_MAX_ROWS);
        for vi in 0..visible {
            if in_r(ctrl_sub_row_rect(vi)) {
                return ControlHit::SubItem(scroll + vi);
            }
        }
        return ControlHit::None;
    }

    let (_, wf_l, wf_r) = ctrl_wifi_rects();
    if in_r(wf_l) {
        return ControlHit::WifiToggle;
    }
    if in_r(wf_r) {
        return ControlHit::WifiSub;
    }
    let (_, bt_l, bt_r) = ctrl_bt_rects();
    if in_r(bt_l) {
        return ControlHit::BtToggle;
    }
    if in_r(bt_r) {
        return ControlHit::BtSub;
    }
    if in_r(ctrl_more_rect()) {
        return ControlHit::More;
    }
    if expanded {
        for (hit, r) in ctrl_drawer_rects() {
            if in_r(r) {
                return hit;
            }
        }
    }
    if has_media {
        let (r_prev, r_play, r_next) = ctrl_media_btn_rects(expanded);
        if in_r(r_prev) {
            return ControlHit::MediaPrev;
        }
        if in_r(r_play) {
            return ControlHit::MediaPlayPause;
        }
        if in_r(r_next) {
            return ControlHit::MediaNext;
        }
    }
    if in_r(ctrl_vol_mute_rect(expanded, has_media)) {
        return ControlHit::VolMute;
    }
    if in_r(ctrl_vol_mixer_rect(expanded, has_media)) {
        return ControlHit::VolMixer;
    }
    let vc = ctrl_vol_card_rect(expanded, has_media);
    if in_r(vc) {
        return ControlHit::VolSlider;
    }
    if in_r(ctrl_main_speed_rect(expanded, has_media)) {
        return ControlHit::SpeedTest;
    }
    if in_r(ctrl_settings_rect(expanded, has_media)) {
        return ControlHit::Settings;
    }
    ControlHit::None
}

// Crisp anti-aliased icons for Battery quick toggles + Quick Control Center

fn draw_energy_leaf_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    // Leaf-shaped stem + battery outline silhouette
    draw_arc(dst, cw, ch, cx + 0.5, cy + 1.0, 5.2, 0.85, -PI * 0.92, -0.1, col);
    draw_arc(dst, cw, ch, cx - 1.5, cy - 1.5, 5.2, 0.85, 0.12, PI * 0.88, col);
    draw_segment(dst, cw, ch, cx - 4.2, cy + 4.4, cx + 3.0, cy - 2.6, 0.8, col);
}

fn draw_keep_awake_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    // Crisp glowing sun/awake beacon icon
    draw_arc(dst, cw, ch, cx, cy, 2.8, 0.9, 0.0, PI * 2.0, col);
    for k in 0..8 {
        let a = (k as f32) * (PI * 0.25);
        let (sa, ca) = a.sin_cos();
        draw_segment(
            dst,
            cw,
            ch,
            cx + ca * 4.4,
            cy + sa * 4.4,
            cx + ca * 6.0,
            cy + sa * 6.0,
            0.75,
            col,
        );
    }
}

fn draw_night_light_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    // Warm crescent moon + 3 subtle glow sparkles
    draw_sleep_moon_icon(dst, cw, ch, cx - 0.6, cy + 0.4, col);
    fill_rrect(dst, cw, ch, cx + 4.2, cy - 5.2, 2.2, 2.2, 1.1, col);
    fill_rrect(dst, cw, ch, cx + 5.8, cy - 1.4, 1.6, 1.6, 0.8, col);
}

fn draw_wifi_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    let by = cy + 4.8;
    draw_arc(dst, cw, ch, cx, by, 9.2, 0.85, -PI * 0.78, -PI * 0.22, col);
    draw_arc(dst, cw, ch, cx, by, 6.0, 0.85, -PI * 0.78, -PI * 0.22, col);
    draw_arc(dst, cw, ch, cx, by, 3.0, 0.85, -PI * 0.78, -PI * 0.22, col);
    fill_rrect(dst, cw, ch, cx - 1.3, by - 1.0, 2.6, 2.6, 1.3, col);
}

fn draw_bluetooth_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    // Classic Bluetooth rune
    draw_segment(dst, cw, ch, cx, cy - 6.6, cx, cy + 6.6, 0.85, col);
    draw_segment(dst, cw, ch, cx, cy - 6.6, cx + 4.2, cy - 3.0, 0.85, col);
    draw_segment(dst, cw, ch, cx + 4.2, cy - 3.0, cx - 3.8, cy + 3.2, 0.85, col);
    draw_segment(dst, cw, ch, cx, cy + 6.6, cx + 4.2, cy + 3.0, 0.85, col);
    draw_segment(dst, cw, ch, cx + 4.2, cy + 3.0, cx - 3.8, cy - 3.2, 0.85, col);
}

fn draw_hamburger_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    // Clean triple-bar hamburger `≡`
    draw_segment(dst, cw, ch, cx - 6.2, cy - 4.4, cx + 6.2, cy - 4.4, 0.9, col);
    draw_segment(dst, cw, ch, cx - 6.2, cy, cx + 6.2, cy, 0.9, col);
    draw_segment(dst, cw, ch, cx - 6.2, cy + 4.4, cx + 6.2, cy + 4.4, 0.9, col);
}

fn draw_airplane_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    // Fuselage (pointing right)
    draw_segment(dst, cw, ch, cx - 6.2, cy, cx + 6.4, cy, 1.05, col);
    // Swept wings
    draw_segment(dst, cw, ch, cx + 1.0, cy, cx - 2.0, cy - 6.0, 0.95, col);
    draw_segment(dst, cw, ch, cx + 1.0, cy, cx - 2.0, cy + 6.0, 0.95, col);
    // Tail stabilizers
    draw_segment(dst, cw, ch, cx - 4.8, cy, cx - 6.6, cy - 2.8, 0.8, col);
    draw_segment(dst, cw, ch, cx - 4.8, cy, cx - 6.6, cy + 2.8, 0.8, col);
}

fn draw_accessibility_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    // Universal human accessibility silhouette
    fill_rrect(dst, cw, ch, cx - 1.6, cy - 6.6, 3.2, 3.2, 1.6, col);
    draw_segment(dst, cw, ch, cx - 5.2, cy - 2.0, cx + 5.2, cy - 2.0, 0.85, col);
    draw_segment(dst, cw, ch, cx, cy - 2.0, cx, cy + 1.8, 0.9, col);
    draw_segment(dst, cw, ch, cx, cy + 1.6, cx - 3.2, cy + 6.2, 0.85, col);
    draw_segment(dst, cw, ch, cx, cy + 1.6, cx + 3.2, cy + 6.2, 0.85, col);
}

fn draw_captions_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    // Rounded caption box outline + 2 subtitle lines inside
    draw_segment(dst, cw, ch, cx - 6.4, cy - 4.6, cx + 6.4, cy - 4.6, 0.75, col);
    draw_segment(dst, cw, ch, cx - 6.4, cy + 4.6, cx + 6.4, cy + 4.6, 0.75, col);
    draw_segment(dst, cw, ch, cx - 6.4, cy - 4.6, cx - 6.4, cy + 4.6, 0.75, col);
    draw_segment(dst, cw, ch, cx + 6.4, cy - 4.6, cx + 6.4, cy + 4.6, 0.75, col);
    draw_segment(dst, cw, ch, cx - 4.0, cy + 0.2, cx - 0.6, cy + 0.2, 0.8, col);
    draw_segment(dst, cw, ch, cx + 1.2, cy + 0.2, cx + 4.0, cy + 0.2, 0.8, col);
    draw_segment(dst, cw, ch, cx - 4.0, cy + 2.4, cx + 2.2, cy + 2.4, 0.8, col);
}

fn draw_hotspot_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    // Broadcast center dot + symmetric left & right waves
    fill_rrect(dst, cw, ch, cx - 1.5, cy - 1.5, 3.0, 3.0, 1.5, col);
    draw_arc(dst, cw, ch, cx, cy, 4.0, 0.75, -0.75, 0.75, col);
    draw_arc(dst, cw, ch, cx, cy, 6.6, 0.75, -0.78, 0.78, col);
    draw_arc(dst, cw, ch, cx, cy, 4.0, 0.75, PI - 0.75, PI + 0.75, col);
    draw_arc(dst, cw, ch, cx, cy, 6.6, 0.75, PI - 0.78, PI + 0.78, col);
}

fn draw_nearby_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    // Crisp opposing transfer arrows `⇄`
    draw_segment(dst, cw, ch, cx - 5.2, cy - 2.4, cx + 5.2, cy - 2.4, 0.85, col);
    draw_segment(dst, cw, ch, cx + 2.6, cy - 5.0, cx + 5.4, cy - 2.4, 0.85, col);
    draw_segment(dst, cw, ch, cx + 2.6, cy + 0.2, cx + 5.4, cy - 2.4, 0.85, col);
    draw_segment(dst, cw, ch, cx + 5.2, cy + 2.6, cx - 5.2, cy + 2.6, 0.85, col);
    draw_segment(dst, cw, ch, cx - 2.6, cy, cx - 5.4, cy + 2.6, 0.85, col);
    draw_segment(dst, cw, ch, cx - 2.6, cy + 5.2, cx - 5.4, cy + 2.6, 0.85, col);
}

fn draw_cast_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    // Monitor frame with wireless waves from bottom-left corner
    draw_segment(dst, cw, ch, cx - 6.2, cy - 4.8, cx + 6.2, cy - 4.8, 0.75, col);
    draw_segment(dst, cw, ch, cx + 6.2, cy - 4.8, cx + 6.2, cy + 4.4, 0.75, col);
    draw_segment(dst, cw, ch, cx - 6.2, cy - 4.8, cx - 6.2, cy - 1.2, 0.75, col);
    draw_segment(dst, cw, ch, cx + 1.0, cy + 4.4, cx + 6.2, cy + 4.4, 0.75, col);
    let ox = cx - 6.0;
    let oy = cy + 4.4;
    draw_arc(dst, cw, ch, ox, oy, 5.2, 0.72, -PI * 0.5, 0.0, col);
    draw_arc(dst, cw, ch, ox, oy, 2.8, 0.72, -PI * 0.5, 0.0, col);
    fill_rrect(dst, cw, ch, ox - 0.8, oy - 0.8, 1.8, 1.8, 0.9, col);
}

fn draw_project_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    // Dual overlapping displays (Project / Extend screen)
    draw_segment(dst, cw, ch, cx - 6.8, cy - 4.6, cx + 1.6, cy - 4.6, 0.75, col);
    draw_segment(dst, cw, ch, cx - 6.8, cy - 4.6, cx - 6.8, cy + 2.4, 0.75, col);
    draw_segment(dst, cw, ch, cx - 6.8, cy + 2.4, cx + 1.6, cy + 2.4, 0.75, col);
    draw_segment(dst, cw, ch, cx + 1.6, cy - 4.6, cx + 1.6, cy + 2.4, 0.75, col);
    // Second screen offset right-down
    draw_segment(dst, cw, ch, cx - 1.2, cy + 4.6, cx + 6.8, cy + 4.6, 0.75, col);
    draw_segment(dst, cw, ch, cx + 6.8, cy - 1.8, cx + 6.8, cy + 4.6, 0.75, col);
    draw_segment(dst, cw, ch, cx + 3.2, cy - 1.8, cx + 6.8, cy - 1.8, 0.75, col);
}

/// Exact replica of Windows 11's "Additional Volume / Sound Mixer + >" icon!
fn draw_vol_mixer_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    // Top mini slider bar with hollow circular knob
    let ty = cy - 3.6;
    draw_segment(dst, cw, ch, cx - 10.0, ty, cx - 4.5, ty, 0.75, col);
    draw_arc(dst, cw, ch, cx - 2.4, ty, 2.0, 0.72, 0.0, PI * 2.0, col);
    draw_segment(dst, cw, ch, cx - 0.3, ty, cx + 2.5, ty, 0.75, col);
    // Bottom mini line + mini speaker icon
    let by = cy + 3.6;
    draw_segment(dst, cw, ch, cx - 10.0, by, cx - 6.8, by, 0.75, col);
    fill_rrect(dst, cw, ch, cx - 5.2, by - 1.6, 2.2, 3.2, 0.5, col);
    draw_segment(dst, cw, ch, cx - 2.6, by - 2.4, cx - 2.6, by + 2.4, 0.85, col);
    draw_arc(dst, cw, ch, cx - 1.4, by, 2.2, 0.65, -0.75, 0.75, col);
    // Right chevron `>`
    draw_segment(dst, cw, ch, cx + 5.8, cy - 3.2, cx + 9.0, cy, 0.75, col);
    draw_segment(dst, cw, ch, cx + 9.0, cy, cx + 5.8, cy + 3.2, 0.75, col);
}

/// Crisp anti-aliased Speedometer gauge icon for the built-in Internet Speed Test button.
fn draw_speedometer_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    // 235° speedometer arc (from bottom-left through top to bottom-right)
    draw_arc(dst, cw, ch, cx, cy + 1.0, 6.4, 0.85, -PI * 1.15, PI * 0.15, col);
    // Needle pointing briskly toward upper-right fast zone + center hub
    draw_segment(dst, cw, ch, cx, cy + 1.4, cx + 4.0, cy - 2.6, 0.85, col);
    fill_rrect(dst, cw, ch, cx - 1.3, cy + 0.1, 2.6, 2.6, 1.3, col);
}

fn format_mbps(v: f64) -> String {
    if v >= 100.0 {
        format!("{v:.0}")
    } else if v >= 10.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.2}")
    }
}

fn format_ms(v: f64) -> String {
    if v >= 10.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    }
}

/// Crisp anti-aliased 8-tooth Windows Settings gear icon (`⚙`).
fn draw_gear_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    draw_arc(dst, cw, ch, cx, cy, 4.4, 0.95, 0.0, PI * 2.0, col);
    draw_arc(dst, cw, ch, cx, cy, 1.8, 0.72, 0.0, PI * 2.0, col);
    for i in 0..8 {
        let ang = (i as f32) * (PI * 0.25);
        let ca = ang.cos();
        let sa = ang.sin();
        draw_segment(
            dst,
            cw,
            ch,
            cx + ca * 4.8,
            cy + sa * 4.8,
            cx + ca * 6.8,
            cy + sa * 6.8,
            1.05,
            col,
        );
    }
}

fn draw_wifi_signal_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, pct: u32, col: [u8; 4]) {
    let by = cy + 4.8;
    let dim = [col[0], col[1], col[2], (col[3] as f32 * 0.28) as u8];
    draw_arc(dst, cw, ch, cx, by, 9.2, 0.85, -PI * 0.78, -PI * 0.22, if pct >= 68 { col } else { dim });
    draw_arc(dst, cw, ch, cx, by, 6.0, 0.85, -PI * 0.78, -PI * 0.22, if pct >= 35 { col } else { dim });
    draw_arc(dst, cw, ch, cx, by, 3.0, 0.85, -PI * 0.78, -PI * 0.22, if pct >= 10 { col } else { dim });
    fill_rrect(dst, cw, ch, cx - 1.3, by - 1.0, 2.6, 2.6, 1.3, col);
}

fn draw_headphones_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    draw_arc(dst, cw, ch, cx, cy + 0.5, 6.2, 0.9, -PI, 0.0, col);
    fill_rrect(dst, cw, ch, cx - 7.4, cy + 0.2, 3.0, 5.6, 1.4, col);
    fill_rrect(dst, cw, ch, cx + 4.4, cy + 0.2, 3.0, 5.6, 1.4, col);
}

fn draw_back_arrow_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    draw_segment(dst, cw, ch, cx - 4.8, cy, cx + 4.8, cy, 0.85, col);
    draw_segment(dst, cw, ch, cx - 4.8, cy, cx - 0.6, cy - 4.0, 0.85, col);
    draw_segment(dst, cw, ch, cx - 4.8, cy, cx - 0.6, cy + 4.0, 0.85, col);
}

fn draw_toggle_switch(dst: &mut [u8], cw: i32, ch: i32, r: [f32; 4], on: bool, hovered: bool) {
    let track = if on {
        if hovered { [42, 168, 255, 245] } else { [20, 148, 255, 235] }
    } else if hovered {
        [255, 255, 255, 58]
    } else {
        [255, 255, 255, 36]
    };
    let rad = r[3] * 0.5;
    fill_rrect(dst, cw, ch, r[0], r[1], r[2], r[3], rad, track);
    let knob_d = r[3] - 6.0;
    let kx = if on { r[0] + r[2] - knob_d - 3.0 } else { r[0] + 3.0 };
    fill_rrect(dst, cw, ch, kx, r[1] + 3.0, knob_d, knob_d, knob_d * 0.5, [252, 253, 255, 255]);
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn render_control_popup(
    dst: &mut [u8],
    sys: &SysSnapshot,
    page: ControlPage,
    hover: ControlHit,
    expanded: bool,
    wifi_nets: &[WifiNetwork],
    bt_devs: &[BtDevice],
    sub_scroll: usize,
    sub_status: &str,
    wifi_pw_ssid: Option<&str>,
    wifi_pw_len: usize,
    speed: &SpeedTestSnapshot,
    media: &MediaSnapshot,
    audio_mixer: &AudioMixerSnapshot,
    net_speed: &NetSpeedSample,
    text: &TextPainter,
) {
    let has_media = media.has_session;
    let (cw, ch) = control_popup_size(page, expanded, has_media);
    let px = CTRL_PAD as f32;
    let py = CTRL_PAD as f32;
    let pw = (cw - CTRL_PAD * 2) as f32;
    let ph = (ch - CTRL_PAD * 2) as f32;

    // 1. Cached obsidian Liquid-Glass card matching Battery & Power popup
    blit_cached_liquid_glass_panel(&POPUP_GLASS_CACHE, dst, cw, ch, px, py, pw, ph, 20.0, 0.91);

    // 1a-0. Inline Audio Output Switcher, Per-App Volume Mixer & Mic Mute Sub-Page!
    if page == ControlPage::Audio {
        let br = ctrl_sub_back_rect();
        if hover == ControlHit::SubBack {
            fill_rrect(dst, cw, ch, br[0], br[1], br[2], br[3], 9.0, [255, 255, 255, 28]);
        }
        draw_back_arrow_icon(
            dst,
            cw,
            ch,
            br[0] + br[2] * 0.5,
            br[1] + br[3] * 0.5,
            [240, 244, 252, 235],
        );
        text.draw(
            dst,
            cw,
            ch,
            text.font_bold_13,
            "Audio & Mixer",
            (br[0] + br[2] + 6.0) as i32,
            (br[1] + 5.0) as i32,
            [248, 250, 255, 255],
        );

        // Mic Mute toggle pill
        let mr = ctrl_audio_mic_rect();
        let m_hov = hover == ControlHit::AudioMicMute;
        let (m_bg, m_fg, m_lbl) = if !audio_mixer.mic_available {
            ([255, 255, 255, 12], [160, 170, 190, 150], "No Mic")
        } else if audio_mixer.mic_muted {
            (
                if m_hov { [255, 78, 68, 170] } else { [235, 64, 54, 125] },
                [255, 236, 234, 255],
                "Mic Muted",
            )
        } else {
            (
                if m_hov { [54, 214, 102, 130] } else { [46, 184, 88, 86] },
                [224, 255, 234, 255],
                "Mic Live",
            )
        };
        fill_rrect(dst, cw, ch, mr[0], mr[1], mr[2], mr[3], 9.0, m_bg);
        text.draw_centered(
            dst,
            cw,
            ch,
            text.font_small_10,
            m_lbl,
            mr[0] + mr[2] * 0.5,
            (mr[1] + 6.0) as i32,
            m_fg,
        );
        fill_rrect(dst, cw, ch, px + 14.0, py + 45.0, pw - 28.0, 1.0, 0.5, [255, 255, 255, 22]);

        // Output Devices section
        text.draw(
            dst,
            cw,
            ch,
            text.font_small_10,
            "OUTPUT DEVICE",
            (px + 16.0) as i32,
            (py + 51.0) as i32,
            [168, 182, 206, 185],
        );
        let n_out = audio_mixer.outputs.len().min(3);
        if n_out == 0 {
            text.draw(
                dst,
                cw,
                ch,
                text.font_small_10,
                "No active playback devices detected",
                (px + 18.0) as i32,
                (py + 72.0) as i32,
                [172, 182, 202, 175],
            );
        } else {
            for (i, dev) in audio_mixer.outputs.iter().take(n_out).enumerate() {
                let r = ctrl_audio_out_row_rect(i);
                let hov = hover == ControlHit::AudioOutput(i);
                let bg = if dev.is_default {
                    if hov { [18, 142, 255, 115] } else { [10, 132, 255, 78] }
                } else if hov {
                    [255, 255, 255, 28]
                } else {
                    [255, 255, 255, 12]
                };
                fill_rrect(dst, cw, ch, r[0], r[1], r[2], r[3], 9.0, bg);
                // Radio dot
                let dcx = r[0] + 13.0;
                let dcy = r[1] + r[3] * 0.5;
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    dcx - 4.0,
                    dcy - 4.0,
                    8.0,
                    8.0,
                    4.0,
                    if dev.is_default { [94, 212, 255, 255] } else { [255, 255, 255, 42] },
                );
                text.draw_clipped(
                    dst,
                    cw,
                    ch,
                    text.font_reg_11,
                    &dev.name,
                    (r[0] + 24.0) as i32,
                    (r[1] + 6.0) as i32,
                    (r[2] - 74.0) as i32,
                    if dev.is_default { [252, 254, 255, 255] } else { [218, 226, 240, 225] },
                );
                if dev.is_default {
                    text.draw(
                        dst,
                        cw,
                        ch,
                        text.font_small_10,
                        "Active",
                        (r[0] + r[2] - 42.0) as i32,
                        (r[1] + 7.0) as i32,
                        [142, 218, 255, 240],
                    );
                }
            }
        }

        // Per-App Volume Mixer section
        let app_hdr_y = py + 66.0 + (n_out.clamp(1, 3) as f32) * 30.0 + 4.0;
        text.draw(
            dst,
            cw,
            ch,
            text.font_small_10,
            "APP VOLUME MIXER",
            (px + 16.0) as i32,
            app_hdr_y as i32,
            [168, 182, 206, 185],
        );
        let max_apps = if n_out <= 2 { 4 } else { 3 };
        if audio_mixer.apps.is_empty() {
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_small_10,
                "No apps with active audio streams right now",
                px + pw * 0.5,
                (app_hdr_y + 28.0) as i32,
                [168, 178, 198, 175],
            );
        } else {
            for (i, app_s) in audio_mixer.apps.iter().take(max_apps).enumerate() {
                let r = ctrl_audio_app_row_rect(i, n_out);
                let hov_m = hover == ControlHit::AudioAppMute(i);
                let hov_s = hover == ControlHit::AudioAppSlider(i);
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    r[0],
                    r[1],
                    r[2],
                    r[3],
                    9.0,
                    if hov_m || hov_s { [255, 255, 255, 22] } else { [255, 255, 255, 11] },
                );
                // App name
                text.draw_clipped(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    &app_s.name,
                    (r[0] + 32.0) as i32,
                    (r[1] + 3.0) as i32,
                    (r[2] - 80.0) as i32,
                    if app_s.muted { [164, 174, 194, 175] } else { [238, 244, 254, 240] },
                );
                // Mute button
                let mr = ctrl_audio_app_mute_rect(r);
                if hov_m {
                    fill_rrect(dst, cw, ch, mr[0], mr[1], mr[2], mr[3], 6.0, [255, 255, 255, 28]);
                }
                draw_speaker_icon(
                    dst,
                    cw,
                    ch,
                    mr[0] + mr[2] * 0.5,
                    mr[1] + mr[3] * 0.5,
                    app_s.muted || app_s.volume_pct == 0,
                    if app_s.muted {
                        [255, 92, 82, 235]
                    } else if hov_m {
                        [255, 255, 255, 255]
                    } else {
                        [210, 222, 242, 225]
                    },
                );
                // Slider track
                let tr = ctrl_audio_app_track_rect(r);
                fill_rrect(dst, cw, ch, tr[0], tr[1], tr[2], tr[3], 3.0, [255, 255, 255, 26]);
                let frac = if app_s.muted { 0.0 } else { app_s.volume_pct as f32 / 100.0 };
                let fw = (tr[2] * frac).max(if frac > 0.0 { 4.0 } else { 0.0 });
                if fw > 0.0 {
                    fill_rrect(dst, cw, ch, tr[0], tr[1], fw, tr[3], 3.0, [10, 132, 255, 230]);
                }
                let kx = tr[0] + tr[2] * frac;
                let ky = tr[1] + tr[3] * 0.5;
                let kr = if hov_s { 5.5 } else { 4.5 };
                fill_rrect(dst, cw, ch, kx - kr, ky - kr, kr * 2.0, kr * 2.0, kr, [248, 250, 255, 255]);
                // Percentage text
                let pct_s = if app_s.muted {
                    "Mute".to_string()
                } else {
                    format!("{}%", app_s.volume_pct)
                };
                text.draw_centered(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    &pct_s,
                    r[0] + r[2] - 20.0,
                    (r[1] + 14.0) as i32,
                    if app_s.muted { [255, 118, 110, 220] } else { [196, 210, 232, 220] },
                );
            }
        }

        // Footer button -> Windows Sound Settings
        let fm = ctrl_sub_more_rect();
        let fm_hov = hover == ControlHit::SubMoreSettings;
        fill_rrect(
            dst,
            cw,
            ch,
            fm[0],
            fm[1],
            fm[2],
            fm[3],
            8.0,
            if fm_hov { [255, 255, 255, 28] } else { [255, 255, 255, 14] },
        );
        text.draw_centered(
            dst,
            cw,
            ch,
            text.font_small_10,
            "More sound settings",
            fm[0] + fm[2] * 0.5,
            (fm[1] + 6.0) as i32,
            if fm_hov { [255, 255, 255, 255] } else { [204, 214, 232, 220] },
        );
        return;
    }

    // 1a. Inline Fast.com-style Pure-Rust Internet Speed Test Page!
    if page == ControlPage::SpeedTest {
        let br = ctrl_sub_back_rect();
        if hover == ControlHit::SubBack {
            fill_rrect(dst, cw, ch, br[0], br[1], br[2], br[3], 9.0, [255, 255, 255, 28]);
        }
        draw_back_arrow_icon(
            dst,
            cw,
            ch,
            br[0] + br[2] * 0.5,
            br[1] + br[3] * 0.5,
            [240, 244, 252, 235],
        );
        text.draw(
            dst,
            cw,
            ch,
            text.font_bold_13,
            "Speed Test",
            (br[0] + br[2] + 6.0) as i32,
            (br[1] + 5.0) as i32,
            [248, 250, 255, 255],
        );

        let running = matches!(
            speed.phase,
            SpeedPhase::Latency | SpeedPhase::Download | SpeedPhase::Upload
        );
        let ar = ctrl_speed_action_rect();
        let a_hov = hover == ControlHit::SpeedAction;
        let a_bg = if running {
            if a_hov { [255, 76, 68, 165] } else { [255, 69, 58, 110] }
        } else if a_hov {
            [36, 162, 255, 235]
        } else {
            [16, 138, 255, 185]
        };
        fill_rrect(dst, cw, ch, ar[0], ar[1], ar[2], ar[3], 9.0, a_bg);
        text.draw_centered(
            dst,
            cw,
            ch,
            text.font_small_10,
            if running { "Stop" } else { "Re-test" },
            ar[0] + ar[2] * 0.5,
            (ar[1] + 6.0) as i32,
            [255, 255, 255, 255],
        );
        fill_rrect(dst, cw, ch, px + 14.0, py + 45.0, pw - 28.0, 1.0, 0.5, [255, 255, 255, 22]);

        // Big Hero Live Speed Card (Fast.com aesthetic)
        let hx = px + 14.0;
        let hy = py + 54.0;
        let hw = pw - 28.0;
        let hh = 108.0;
        fill_rrect(dst, cw, ch, hx, hy, hw, hh, 14.0, [255, 255, 255, 15]);
        fill_rrect(dst, cw, ch, hx + 8.0, hy, hw - 16.0, 1.0, 0.5, [255, 255, 255, 42]);

        let (phase_label, phase_col, bar_col) = match speed.phase {
            SpeedPhase::Idle => ("Ready to test", [198, 208, 228, 200], [64, 178, 255, 235]),
            SpeedPhase::Latency => ("Measuring idle latency...", [132, 238, 168, 240], [56, 214, 114, 240]),
            SpeedPhase::Download => ("Testing download speed...", [124, 204, 255, 245], [48, 176, 255, 245]),
            SpeedPhase::Upload => ("Testing upload speed...", [188, 168, 255, 245], [148, 128, 255, 245]),
            SpeedPhase::Done => ("Your Internet speed", [140, 236, 172, 240], [48, 209, 88, 245]),
            SpeedPhase::Error => (
                if speed.error_msg.is_empty() {
                    "Speed test failed"
                } else {
                    speed.error_msg.as_str()
                },
                [255, 134, 124, 245],
                [255, 82, 74, 235],
            ),
        };
        text.draw_centered_clipped(
            dst,
            cw,
            ch,
            text.font_small_10,
            phase_label,
            hx + hw * 0.5,
            (hy + 10.0) as i32,
            (hw - 20.0) as i32,
            phase_col,
        );

        // Big Hero Number + smaller "Mbps" unit right beside the baseline
        let hero_num = if speed.hero_mbps > 0.005 {
            format_mbps(speed.hero_mbps)
        } else if running {
            "...".to_string()
        } else {
            "--".to_string()
        };
        let hero_unit = "Mbps";
        let (nw, _) = text.measure(text.font_speed_40, &hero_num);
        let (uw, _) = text.measure(text.font_semi_12, hero_unit);
        let total_w = nw + 5 + uw;
        let x_start = (hx + (hw - total_w as f32) * 0.5).round() as i32;
        let num_col = if speed.phase == SpeedPhase::Error {
            [255, 150, 142, 235]
        } else if running {
            [240, 246, 255, 238]
        } else {
            [252, 254, 255, 255]
        };
        text.draw(
            dst,
            cw,
            ch,
            text.font_speed_40,
            &hero_num,
            x_start,
            (hy + 26.0) as i32,
            num_col,
        );
        text.draw(
            dst,
            cw,
            ch,
            text.font_semi_12,
            hero_unit,
            x_start + nw + 5,
            (hy + 53.0) as i32,
            [185, 198, 220, 200],
        );

        // Sleek progress bar along bottom of hero card
        let pb_x = hx + 18.0;
        let pb_y = hy + hh - 16.0;
        let pb_w = hw - 36.0;
        fill_rrect(dst, cw, ch, pb_x, pb_y, pb_w, 4.5, 2.25, [255, 255, 255, 26]);
        let fill_w = (pb_w * speed.progress.clamp(0.0, 1.0)).max(if speed.progress > 0.01 { 6.0 } else { 0.0 });
        if fill_w > 0.5 {
            fill_rrect(dst, cw, ch, pb_x, pb_y, fill_w, 4.5, 2.25, bar_col);
        }

        // 4 Stat Cards in a 2x2 Grid: Download | Upload | Idle Latency | Loaded Latency
        let gap = 8.0;
        let cw_stat = (hw - gap) * 0.5;
        let ch_stat = 58.0;
        let y_row1 = hy + hh + 8.0;
        let y_row2 = y_row1 + ch_stat + 8.0;

        let stats: [([f32; 4], &str, Option<String>, &str, [u8; 4], bool); 4] = [
            (
                [hx, y_row1, cw_stat, ch_stat],
                "Download",
                speed.download_mbps.map(format_mbps),
                "Mbps",
                [64, 178, 255, 255],
                speed.phase == SpeedPhase::Download,
            ),
            (
                [hx + cw_stat + gap, y_row1, cw_stat, ch_stat],
                "Upload",
                speed.upload_mbps.map(format_mbps),
                "Mbps",
                [164, 142, 255, 255],
                speed.phase == SpeedPhase::Upload,
            ),
            (
                [hx, y_row2, cw_stat, ch_stat],
                "Idle Latency",
                speed.idle_ms.map(format_ms),
                "ms",
                [64, 224, 126, 255],
                speed.phase == SpeedPhase::Latency,
            ),
            (
                [hx + cw_stat + gap, y_row2, cw_stat, ch_stat],
                "Loaded Latency",
                speed.loaded_ms.map(format_ms),
                "ms",
                [255, 190, 74, 255],
                speed.phase == SpeedPhase::Download,
            ),
        ];

        for (r, label, val_opt, unit, accent, active) in stats {
            fill_rrect(
                dst,
                cw,
                ch,
                r[0],
                r[1],
                r[2],
                r[3],
                12.0,
                if active { [255, 255, 255, 24] } else { [255, 255, 255, 13] },
            );
            fill_rrect(
                dst,
                cw,
                ch,
                r[0] + 8.0,
                r[1],
                r[2] - 16.0,
                1.0,
                0.5,
                if active {
                    [accent[0], accent[1], accent[2], 140]
                } else {
                    [255, 255, 255, 28]
                },
            );
            // Tiny colored accent indicator dot + metric label
            fill_rrect(dst, cw, ch, r[0] + 11.0, r[1] + 12.0, 5.0, 5.0, 2.5, accent);
            text.draw(
                dst,
                cw,
                ch,
                text.font_small_10,
                label,
                (r[0] + 21.0) as i32,
                (r[1] + 8.0) as i32,
                [196, 206, 224, 205],
            );

            // Big metric value + visibly smaller unit (`Mbps` or `ms`) right beside its baseline!
            let val_str = val_opt.as_deref().unwrap_or("--");
            let (vw, _) = text.measure(text.font_stat_18, val_str);
            let val_col = if val_opt.is_some() {
                [248, 250, 255, 255]
            } else {
                [160, 170, 190, 145]
            };
            let vx = (r[0] + 12.0) as i32;
            let vy = (r[1] + 26.0) as i32;
            text.draw(dst, cw, ch, text.font_stat_18, val_str, vx, vy, val_col);
            text.draw(
                dst,
                cw,
                ch,
                text.font_small_10,
                unit,
                vx + vw + 4,
                vy + 9,
                [175, 186, 208, 185],
            );
        }

        // Subtle footer info line
        let foot_y = py + ph - 30.0;
        fill_rrect(dst, cw, ch, px + 14.0, foot_y, pw - 28.0, 1.0, 0.5, [255, 255, 255, 18]);
        let foot_txt = if !sys.wifi_ssid.is_empty() && sys.wifi_connected {
            format!("{} · speed.cloudflare.com", sys.wifi_ssid)
        } else {
            "Cloudflare Edge · speed.cloudflare.com".to_string()
        };
        text.draw_centered_clipped(
            dst,
            cw,
            ch,
            text.font_small_10,
            &foot_txt,
            px + pw * 0.5,
            (foot_y + 8.0) as i32,
            (pw - 28.0) as i32,
            [176, 186, 206, 170],
        );
        return;
    }

    // 1b. Inline Wi-Fi or Bluetooth Sub-Page!
    if page != ControlPage::Main {
        let is_wifi = page == ControlPage::Wifi;
        let radio_on = if is_wifi { sys.wifi_on } else { sys.bt_on };

        // Header: [← Back]  Title   [↻ Refresh]  [ON/OFF Switch]
        let br = ctrl_sub_back_rect();
        if hover == ControlHit::SubBack {
            fill_rrect(dst, cw, ch, br[0], br[1], br[2], br[3], 9.0, [255, 255, 255, 28]);
        }
        draw_back_arrow_icon(
            dst,
            cw,
            ch,
            br[0] + br[2] * 0.5,
            br[1] + br[3] * 0.5,
            [240, 244, 252, 235],
        );
        text.draw(
            dst,
            cw,
            ch,
            text.font_bold_13,
            if is_wifi { "Wi-Fi" } else { "Bluetooth" },
            (br[0] + br[2] + 6.0) as i32,
            (br[1] + 5.0) as i32,
            [248, 250, 255, 255],
        );

        if is_wifi {
            let net_lbl = format!(
                "↓{} ↑{}",
                NetSpeedSample::fmt_rate(net_speed.rx_bytes_per_sec),
                NetSpeedSample::fmt_rate(net_speed.tx_bytes_per_sec)
            );
            text.draw_clipped(
                dst,
                cw,
                ch,
                text.font_small_10,
                &net_lbl,
                (br[0] + br[2] + 54.0) as i32,
                (br[1] + 8.0) as i32,
                96,
                [142, 216, 238, 215],
            );
            let sp = ctrl_sub_speed_rect();
            if hover == ControlHit::SpeedTest {
                fill_rrect(dst, cw, ch, sp[0], sp[1], sp[2], sp[3], 9.0, [255, 255, 255, 28]);
            }
            draw_speedometer_icon(
                dst,
                cw,
                ch,
                sp[0] + sp[2] * 0.5,
                sp[1] + sp[3] * 0.5,
                if hover == ControlHit::SpeedTest {
                    [110, 206, 255, 255]
                } else {
                    [220, 226, 240, 210]
                },
            );
        }

        let rr = ctrl_sub_refresh_rect();
        if hover == ControlHit::SubRefresh {
            fill_rrect(dst, cw, ch, rr[0], rr[1], rr[2], rr[3], 9.0, [255, 255, 255, 28]);
        }
        draw_restart_icon(
            dst,
            cw,
            ch,
            rr[0] + rr[2] * 0.5,
            rr[1] + rr[3] * 0.5,
            if hover == ControlHit::SubRefresh {
                [252, 254, 255, 255]
            } else {
                [220, 226, 240, 210]
            },
        );
        draw_toggle_switch(
            dst,
            cw,
            ch,
            ctrl_sub_toggle_rect(),
            radio_on,
            hover == ControlHit::SubToggle,
        );
        fill_rrect(dst, cw, ch, px + 14.0, py + 45.0, pw - 28.0, 1.0, 0.5, [255, 255, 255, 22]);

        if is_wifi && wifi_pw_ssid.is_some() {
            let ssid = wifi_pw_ssid.unwrap_or("");
            text.draw_clipped(
                dst,
                cw,
                ch,
                text.font_semi_12,
                &format!("Connect to {ssid}"),
                (px + 18.0) as i32,
                (py + 72.0) as i32,
                (pw - 36.0) as i32,
                [248, 250, 255, 255],
            );
            text.draw(
                dst,
                cw,
                ch,
                text.font_reg_11,
                "Enter the network security key:",
                (px + 18.0) as i32,
                (py + 98.0) as i32,
                [206, 214, 232, 210],
            );
            // Glass password field
            let ib = [px + 18.0, py + 124.0, pw - 36.0, 38.0];
            fill_rrect(dst, cw, ch, ib[0], ib[1], ib[2], ib[3], 10.0, [255, 255, 255, 22]);
            fill_rrect(dst, cw, ch, ib[0] + 6.0, ib[1] + ib[3] - 2.0, ib[2] - 12.0, 2.0, 1.0, [48, 176, 255, 230]);
            let masked: String = if wifi_pw_len == 0 {
                "Type password and press Enter...".to_string()
            } else {
                "•".repeat(wifi_pw_len.min(32))
            };
            text.draw_clipped(
                dst,
                cw,
                ch,
                text.font_semi_12,
                &masked,
                (ib[0] + 12.0) as i32,
                (ib[1] + 10.0) as i32,
                (ib[2] - 24.0) as i32,
                if wifi_pw_len == 0 {
                    [180, 188, 208, 150]
                } else {
                    [250, 252, 255, 255]
                },
            );
            let (cr, canr) = ctrl_wifi_pw_buttons();
            fill_rrect(
                dst,
                cw,
                ch,
                cr[0],
                cr[1],
                cr[2],
                cr[3],
                10.0,
                if hover == ControlHit::WifiPwConnect {
                    [24, 152, 255, 235]
                } else {
                    [10, 132, 255, 190]
                },
            );
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_semi_12,
                "Connect",
                cr[0] + cr[2] * 0.5,
                (cr[1] + 9.0) as i32,
                [255, 255, 255, 255],
            );
            fill_rrect(
                dst,
                cw,
                ch,
                canr[0],
                canr[1],
                canr[2],
                canr[3],
                10.0,
                if hover == ControlHit::WifiPwCancel {
                    [255, 255, 255, 34]
                } else {
                    [255, 255, 255, 16]
                },
            );
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_semi_12,
                "Cancel",
                canr[0] + canr[2] * 0.5,
                (canr[1] + 9.0) as i32,
                [235, 240, 250, 230],
            );
        } else if !radio_on {
            // Centered Radio-OFF state with instant Turn On pill
            let cx = px + pw * 0.5;
            if is_wifi {
                draw_wifi_icon(dst, cw, ch, cx, py + 124.0, [180, 190, 210, 145]);
            } else {
                draw_bluetooth_icon(dst, cw, ch, cx, py + 124.0, [180, 190, 210, 145]);
            }
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_semi_12,
                if is_wifi { "Wi-Fi is turned off" } else { "Bluetooth is turned off" },
                cx,
                (py + 150.0) as i32,
                [230, 234, 246, 215],
            );
            let cta = ctrl_sub_off_cta_rect();
            fill_rrect(
                dst,
                cw,
                ch,
                cta[0],
                cta[1],
                cta[2],
                cta[3],
                11.0,
                if hover == ControlHit::SubToggle {
                    [24, 152, 255, 230]
                } else {
                    [10, 132, 255, 175]
                },
            );
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_reg_11,
                if is_wifi { "Turn on Wi-Fi" } else { "Turn on Bluetooth" },
                cta[0] + cta[2] * 0.5,
                (cta[1] + 8.0) as i32,
                [255, 255, 255, 255],
            );
        } else if is_wifi {
            if wifi_nets.is_empty() {
                text.draw_centered(
                    dst,
                    cw,
                    ch,
                    text.font_reg_11,
                    "Scanning for nearby Wi-Fi networks...",
                    px + pw * 0.5,
                    (py + 148.0) as i32,
                    [200, 210, 228, 185],
                );
            } else {
                let visible = wifi_nets.len().saturating_sub(sub_scroll).min(CTRL_SUB_MAX_ROWS);
                for vi in 0..visible {
                    let idx = sub_scroll + vi;
                    let net = &wifi_nets[idx];
                    let r = ctrl_sub_row_rect(vi);
                    let is_hov = hover == ControlHit::SubItem(idx);
                    let bg = if net.connected {
                        if is_hov { [10, 140, 255, 92] } else { [10, 132, 255, 62] }
                    } else if is_hov {
                        [255, 255, 255, 26]
                    } else {
                        [255, 255, 255, 12]
                    };
                    fill_rrect(dst, cw, ch, r[0], r[1], r[2], r[3], 11.0, bg);
                    if net.connected || is_hov {
                        fill_rrect(
                            dst,
                            cw,
                            ch,
                            r[0] + 7.0,
                            r[1],
                            r[2] - 14.0,
                            1.0,
                            0.5,
                            if net.connected { [130, 206, 255, 110] } else { [255, 255, 255, 52] },
                        );
                    }
                    let icol = if net.connected {
                        [252, 254, 255, 255]
                    } else {
                        [230, 236, 246, 230]
                    };
                    draw_wifi_signal_icon(dst, cw, ch, r[0] + 20.0, r[1] + 21.0, net.signal_pct, icol);
                    if net.secured {
                        // Subtle mini lock dot in bottom-right of signal icon
                        fill_rrect(dst, cw, ch, r[0] + 26.5, r[1] + 24.5, 4.5, 4.0, 1.0, [215, 224, 240, 210]);
                    }
                    let sub_txt = if net.connected {
                        if net.secured { "Connected · Secured" } else { "Connected" }
                    } else if net.has_profile {
                        if net.secured { "Saved · Secured" } else { "Saved · Open" }
                    } else if net.secured {
                        "Secured"
                    } else {
                        "Open"
                    };
                    let action_w = if net.connected || is_hov { 76 } else { 12 };
                    text.draw_clipped(
                        dst,
                        cw,
                        ch,
                        text.font_reg_11,
                        &net.ssid,
                        (r[0] + 38.0) as i32,
                        (r[1] + 7.0) as i32,
                        (r[2] as i32 - 42 - action_w).max(60),
                        [248, 250, 255, 250],
                    );
                    text.draw_clipped(
                        dst,
                        cw,
                        ch,
                        text.font_small_10,
                        sub_txt,
                        (r[0] + 38.0) as i32,
                        (r[1] + 23.0) as i32,
                        (r[2] as i32 - 42 - action_w).max(60),
                        if net.connected {
                            [145, 218, 255, 245]
                        } else {
                            [185, 194, 214, 185]
                        },
                    );
                    if net.connected || is_hov {
                        let pill_w = if net.connected { 68.0 } else { 58.0 };
                        let pr = [r[0] + r[2] - pill_w - 8.0, r[1] + 10.0, pill_w, 24.0];
                        fill_rrect(
                            dst,
                            cw,
                            ch,
                            pr[0],
                            pr[1],
                            pr[2],
                            pr[3],
                            8.0,
                            if net.connected {
                                [255, 255, 255, if is_hov { 42 } else { 26 }]
                            } else {
                                [24, 148, 255, 210]
                            },
                        );
                        text.draw_centered(
                            dst,
                            cw,
                            ch,
                            text.font_small_10,
                            if net.connected { "Disconnect" } else { "Connect" },
                            pr[0] + pr[2] * 0.5,
                            (pr[1] + 5.0) as i32,
                            [255, 255, 255, 255],
                        );
                    }
                }
            }
        } else {
            // Bluetooth paired device list
            if bt_devs.is_empty() {
                text.draw_centered(
                    dst,
                    cw,
                    ch,
                    text.font_reg_11,
                    "No paired Bluetooth devices",
                    px + pw * 0.5,
                    (py + 136.0) as i32,
                    [220, 226, 240, 210],
                );
                text.draw_centered(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    "Click below to pair a new device",
                    px + pw * 0.5,
                    (py + 158.0) as i32,
                    [175, 184, 205, 175],
                );
            } else {
                let visible = bt_devs.len().saturating_sub(sub_scroll).min(CTRL_SUB_MAX_ROWS);
                for vi in 0..visible {
                    let idx = sub_scroll + vi;
                    let dev = &bt_devs[idx];
                    let r = ctrl_sub_row_rect(vi);
                    let is_hov = hover == ControlHit::SubItem(idx);
                    let bg = if dev.connected {
                        if is_hov { [10, 140, 255, 92] } else { [10, 132, 255, 62] }
                    } else if is_hov {
                        [255, 255, 255, 26]
                    } else {
                        [255, 255, 255, 12]
                    };
                    fill_rrect(dst, cw, ch, r[0], r[1], r[2], r[3], 11.0, bg);
                    let icol = if dev.connected {
                        [252, 254, 255, 255]
                    } else {
                        [230, 236, 246, 230]
                    };
                    if dev.is_audio {
                        draw_headphones_icon(dst, cw, ch, r[0] + 20.0, r[1] + 22.0, icol);
                    } else {
                        draw_bluetooth_icon(dst, cw, ch, r[0] + 20.0, r[1] + 22.0, icol);
                    }
                    let action_w = if dev.connected || is_hov { 76 } else { 12 };
                    text.draw_clipped(
                        dst,
                        cw,
                        ch,
                        text.font_reg_11,
                        &dev.name,
                        (r[0] + 38.0) as i32,
                        (r[1] + 7.0) as i32,
                        (r[2] as i32 - 42 - action_w).max(60),
                        [248, 250, 255, 250],
                    );
                    let bt_sub = if dev.connected {
                        if let Some(bpct) = dev.battery_pct {
                            format!("Connected · {bpct}%")
                        } else {
                            "Connected".to_string()
                        }
                    } else {
                        "Paired".to_string()
                    };
                    let bt_sub_col = if dev.connected {
                        match dev.battery_pct {
                            Some(b) if b <= 20 => [255, 118, 108, 245],
                            Some(b) if b <= 40 => [255, 198, 92, 245],
                            _ => [130, 242, 168, 245],
                        }
                    } else {
                        [185, 194, 214, 185]
                    };
                    text.draw_clipped(
                        dst,
                        cw,
                        ch,
                        text.font_small_10,
                        &bt_sub,
                        (r[0] + 38.0) as i32,
                        (r[1] + 23.0) as i32,
                        (r[2] as i32 - 42 - action_w).max(60),
                        bt_sub_col,
                    );
                    if dev.connected || is_hov {
                        let pill_w = if dev.connected { 68.0 } else { 58.0 };
                        let pr = [r[0] + r[2] - pill_w - 8.0, r[1] + 10.0, pill_w, 24.0];
                        fill_rrect(
                            dst,
                            cw,
                            ch,
                            pr[0],
                            pr[1],
                            pr[2],
                            pr[3],
                            8.0,
                            if dev.connected {
                                [255, 255, 255, if is_hov { 42 } else { 26 }]
                            } else {
                                [24, 148, 255, 210]
                            },
                        );
                        text.draw_centered(
                            dst,
                            cw,
                            ch,
                            text.font_small_10,
                            if dev.connected { "Disconnect" } else { "Connect" },
                            pr[0] + pr[2] * 0.5,
                            (pr[1] + 5.0) as i32,
                            [255, 255, 255, 255],
                        );
                    }
                }
            }
        }

        // Optional brief inline status feedback (e.g. "Connecting..." / "Refreshing...")
        if !sub_status.is_empty() {
            text.draw_centered_clipped(
                dst,
                cw,
                ch,
                text.font_small_10,
                sub_status,
                px + pw * 0.5,
                (py + ph - 54.0) as i32,
                (pw - 32.0) as i32,
                [145, 216, 255, 235],
            );
        }

        // Sub-page footer: More Wi-Fi / Bluetooth settings ›
        let mr = ctrl_sub_more_rect();
        fill_rrect(dst, cw, ch, mr[0], mr[1] - 7.0, mr[2], 1.0, 0.5, [255, 255, 255, 22]);
        fill_rrect(
            dst,
            cw,
            ch,
            mr[0],
            mr[1],
            mr[2],
            mr[3],
            9.0,
            if hover == ControlHit::SubMoreSettings {
                [255, 255, 255, 28]
            } else {
                [255, 255, 255, 10]
            },
        );
        text.draw(
            dst,
            cw,
            ch,
            text.font_reg_11,
            if is_wifi {
                "More Wi-Fi settings"
            } else {
                "Add device / More Bluetooth settings"
            },
            (mr[0] + 10.0) as i32,
            (mr[1] + 6.0) as i32,
            [232, 236, 246, 225],
        );
        let chx = mr[0] + mr[2] - 13.0;
        let chy = mr[1] + mr[3] * 0.5;
        draw_segment(dst, cw, ch, chx - 2.2, chy - 3.4, chx + 1.6, chy, 0.75, [220, 226, 240, 175]);
        draw_segment(dst, cw, ch, chx + 1.6, chy, chx - 2.2, chy + 3.4, 0.75, [220, 226, 240, 175]);
        return;
    }

    // 2. Main Page Top Row: Split Wi-Fi Tile | Split Bluetooth Tile | Triple-Line Hamburger (`More`)
    let draw_split_tile = |dst: &mut [u8],
                           full: [f32; 4],
                           left: [f32; 4],
                           right: [f32; 4],
                           active: bool,
                           hov_l: bool,
                           hov_r: bool,
                           label: &str,
                           is_wifi: bool| {
        let base_bg = if active {
            [10, 132, 255, 88]
        } else {
            [255, 255, 255, 16]
        };
        fill_rrect(dst, cw, ch, full[0], full[1], full[2], full[3], 13.0, base_bg);
        if hov_l {
            fill_rrect(
                dst,
                cw,
                ch,
                left[0] + 2.0,
                left[1] + 2.0,
                left[2] - 3.0,
                left[3] - 4.0,
                10.0,
                if active { [255, 255, 255, 34] } else { [255, 255, 255, 22] },
            );
        }
        if hov_r {
            fill_rrect(
                dst,
                cw,
                ch,
                right[0] + 2.0,
                right[1] + 2.0,
                right[2] - 4.0,
                right[3] - 4.0,
                10.0,
                if active { [255, 255, 255, 34] } else { [255, 255, 255, 22] },
            );
        }
        // Subtle vertical split hairline between ON/OFF toggle (left) and inline picker `>` (right)
        fill_rrect(
            dst,
            cw,
            ch,
            right[0],
            full[1] + 8.0,
            1.0,
            full[3] - 28.0,
            0.5,
            if active { [255, 255, 255, 78] } else { [255, 255, 255, 34] },
        );
        fill_rrect(
            dst,
            cw,
            ch,
            full[0] + 8.0,
            full[1],
            full[2] - 16.0,
            1.0,
            0.5,
            if active {
                [140, 208, 255, 140]
            } else {
                [255, 255, 255, if hov_l || hov_r { 64 } else { 36 }]
            },
        );
        let icol = if active {
            [252, 254, 255, 255]
        } else {
            [232, 236, 246, 230]
        };
        let lcx = left[0] + left[2] * 0.5;
        let icy = full[1] + 21.0;
        if is_wifi {
            draw_wifi_icon(dst, cw, ch, lcx, icy, icol);
        } else {
            draw_bluetooth_icon(dst, cw, ch, lcx, icy, icol);
        }
        let rcx = right[0] + right[2] * 0.5;
        draw_segment(dst, cw, ch, rcx - 2.2, icy - 3.6, rcx + 1.8, icy, 0.8, icol);
        draw_segment(dst, cw, ch, rcx + 1.8, icy, rcx - 2.2, icy + 3.6, 0.8, icol);
        text.draw_centered_clipped(
            dst,
            cw,
            ch,
            text.font_small_10,
            label,
            full[0] + full[2] * 0.5,
            (full[1] + 38.0) as i32,
            (full[2] - 12.0) as i32,
            icol,
        );
    };

    let (wf_f, wf_l, wf_r) = ctrl_wifi_rects();
    let wifi_label = if !sys.wifi_on {
        "Wi-Fi · Off"
    } else if sys.wifi_connected && !sys.wifi_ssid.is_empty() {
        sys.wifi_ssid.as_str()
    } else {
        "Wi-Fi"
    };
    draw_split_tile(
        dst,
        wf_f,
        wf_l,
        wf_r,
        sys.wifi_on,
        hover == ControlHit::WifiToggle,
        hover == ControlHit::WifiSub,
        wifi_label,
        true,
    );

    let (bt_f, bt_l, bt_r) = ctrl_bt_rects();
    let bt_label = if sys.bt_on { "Bluetooth" } else { "BT · Off" };
    draw_split_tile(
        dst,
        bt_f,
        bt_l,
        bt_r,
        sys.bt_on,
        hover == ControlHit::BtToggle,
        hover == ControlHit::BtSub,
        bt_label,
        false,
    );

    // Tile 3: Triple-Line Hamburger (`More`)
    let mr = ctrl_more_rect();
    let m_hov = hover == ControlHit::More;
    let m_bg = if expanded {
        // Subtle sea-green tint (same depth as the blue "on" tiles) so "Less" reads as distinct
        if m_hov { [50, 164, 128, 118] } else { [48, 154, 120, 88] }
    } else if m_hov {
        [226, 230, 237, 30]
    } else {
        [226, 230, 237, 16]
    };
    fill_rrect(dst, cw, ch, mr[0], mr[1], mr[2], mr[3], 13.0, m_bg);
    fill_rrect(
        dst,
        cw,
        ch,
        mr[0] + 8.0,
        mr[1],
        mr[2] - 16.0,
        1.0,
        0.5,
        if expanded {
            [160, 226, 200, 140]
        } else {
            [226, 230, 237, if m_hov { 64 } else { 36 }]
        },
    );
    let mcol = if expanded {
        [252, 254, 255, 255]
    } else {
        [232, 236, 246, 230]
    };
    draw_hamburger_icon(dst, cw, ch, mr[0] + mr[2] * 0.5, mr[1] + 21.0, mcol);
    text.draw_centered(
        dst,
        cw,
        ch,
        text.font_small_10,
        if expanded { "Less" } else { "More" },
        mr[0] + mr[2] * 0.5,
        (mr[1] + 38.0) as i32,
        mcol,
    );

    // 3. Expandable Hamburger Drawer: Airplane, Accessibility, Live Captions, Hotspot, Nearby Share, Cast, Project
    if expanded {
        for (hit, r) in ctrl_drawer_rects() {
            let is_hov = hover == hit;
            fill_rrect(
                dst,
                cw,
                ch,
                r[0],
                r[1],
                r[2],
                r[3],
                11.0,
                if is_hov { [255, 255, 255, 30] } else { [255, 255, 255, 14] },
            );
            if is_hov {
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    r[0] + 7.0,
                    r[1],
                    r[2] - 14.0,
                    1.0,
                    0.5,
                    [255, 255, 255, 64],
                );
            }
            let icol = if is_hov {
                [252, 254, 255, 255]
            } else {
                [226, 232, 244, 225]
            };

            if hit == ControlHit::Project {
                // Full-width horizontal Project bar
                draw_project_icon(dst, cw, ch, r[0] + 22.0, r[1] + r[3] * 0.5, icol);
                text.draw(
                    dst,
                    cw,
                    ch,
                    text.font_reg_11,
                    "Project",
                    (r[0] + 40.0) as i32,
                    (r[1] + 11.0) as i32,
                    icol,
                );
                text.draw(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    "Extend / Duplicate display",
                    (r[0] + 92.0) as i32,
                    (r[1] + 12.0) as i32,
                    [188, 196, 214, 175],
                );
                let chx = r[0] + r[2] - 13.0;
                let chy = r[1] + r[3] * 0.5;
                draw_segment(dst, cw, ch, chx - 2.2, chy - 3.2, chx + 1.4, chy, 0.75, [220, 226, 240, 175]);
                draw_segment(dst, cw, ch, chx + 1.4, chy, chx - 2.2, chy + 3.2, 0.75, [220, 226, 240, 175]);
            } else {
                let icx = r[0] + r[2] * 0.5;
                let icy = r[1] + 17.0;
                let label = match hit {
                    ControlHit::Airplane => {
                        draw_airplane_icon(dst, cw, ch, icx, icy, icol);
                        "Airplane"
                    }
                    ControlHit::Accessibility => {
                        draw_accessibility_icon(dst, cw, ch, icx, icy, icol);
                        "Accessibility"
                    }
                    ControlHit::LiveCaptions => {
                        draw_captions_icon(dst, cw, ch, icx, icy, icol);
                        "Live captions"
                    }
                    ControlHit::Hotspot => {
                        draw_hotspot_icon(dst, cw, ch, icx, icy, icol);
                        "Hotspot"
                    }
                    ControlHit::NearbyShare => {
                        draw_nearby_icon(dst, cw, ch, icx, icy, icol);
                        "Nearby share"
                    }
                    ControlHit::Cast => {
                        draw_cast_icon(dst, cw, ch, icx, icy, icol);
                        "Cast"
                    }
                    _ => "",
                };
                text.draw_centered_clipped(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    label,
                    icx,
                    (r[1] + 29.0) as i32,
                    (r[2] - 8.0) as i32,
                    [232, 236, 246, 220],
                );
            }
        }
    }

    // 3b. Now Playing Media Card (WinRT SMTC — appears dynamically whenever media is active!)
    if has_media {
        let mc = ctrl_media_card_rect(expanded);
        fill_rrect(dst, cw, ch, mc[0], mc[1], mc[2], mc[3], 13.0, [255, 255, 255, 18]);
        fill_rrect(dst, cw, ch, mc[0] + 8.0, mc[1], mc[2] - 16.0, 1.0, 0.5, [255, 255, 255, 42]);

        // Sleek music emblem tile on left
        let em = [mc[0] + 9.0, mc[1] + 10.0, 36.0, 36.0];
        fill_rrect(
            dst,
            cw,
            ch,
            em[0],
            em[1],
            em[2],
            em[3],
            10.0,
            if media.playing {
                [10, 132, 255, 118]
            } else {
                [255, 255, 255, 24]
            },
        );
        let ecx = em[0] + em[2] * 0.5;
        let ecy = em[1] + em[3] * 0.5;
        let eq_col = if media.playing {
            [140, 220, 255, 255]
        } else {
            [210, 218, 234, 210]
        };
        if media.playing {
            // Crisp 3-bar equalizer emblem
            fill_rrect(dst, cw, ch, ecx - 6.5, ecy - 2.0, 3.0, 9.0, 1.5, eq_col);
            fill_rrect(dst, cw, ch, ecx - 1.5, ecy - 7.0, 3.0, 14.0, 1.5, [248, 252, 255, 255]);
            fill_rrect(dst, cw, ch, ecx + 3.5, ecy - 4.0, 3.0, 11.0, 1.5, eq_col);
        } else {
            // Crisp musical note emblem
            draw_segment(dst, cw, ch, ecx - 2.5, ecy - 5.0, ecx - 2.5, ecy + 3.5, 0.9, eq_col);
            draw_segment(dst, cw, ch, ecx + 4.0, ecy - 6.5, ecx + 4.0, ecy + 2.0, 0.9, eq_col);
            draw_segment(dst, cw, ch, ecx - 2.5, ecy - 5.0, ecx + 4.0, ecy - 6.5, 1.0, eq_col);
            fill_rrect(dst, cw, ch, ecx - 6.0, ecy + 1.8, 4.4, 3.6, 1.8, eq_col);
            fill_rrect(dst, cw, ch, ecx + 0.5, ecy + 0.3, 4.4, 3.6, 1.8, eq_col);
        }

        let title_str = if media.title.is_empty() {
            "Now Playing"
        } else {
            &media.title
        };
        let artist_str = if media.artist.is_empty() {
            if media.playing { "Playing" } else { "Paused" }
        } else {
            &media.artist
        };
        text.draw_clipped(
            dst,
            cw,
            ch,
            text.font_semi_12,
            title_str,
            (mc[0] + 54.0) as i32,
            (mc[1] + 10.0) as i32,
            148,
            [248, 250, 255, 255],
        );
        text.draw_clipped(
            dst,
            cw,
            ch,
            text.font_small_10,
            artist_str,
            (mc[0] + 54.0) as i32,
            (mc[1] + 28.0) as i32,
            148,
            [188, 198, 218, 215],
        );

        let (r_prev, r_play, r_next) = ctrl_media_btn_rects(expanded);
        // Prev button (`|<`)
        if hover == ControlHit::MediaPrev {
            fill_rrect(dst, cw, ch, r_prev[0], r_prev[1], r_prev[2], r_prev[3], 8.0, [255, 255, 255, 32]);
        }
        let pcx = r_prev[0] + r_prev[2] * 0.5;
        let pcy = r_prev[1] + r_prev[3] * 0.5;
        let pcol = [235, 240, 250, 235];
        draw_segment(dst, cw, ch, pcx - 4.0, pcy - 4.0, pcx - 4.0, pcy + 4.0, 0.85, pcol);
        draw_segment(dst, cw, ch, pcx + 3.5, pcy - 4.0, pcx - 2.2, pcy, 0.85, pcol);
        draw_segment(dst, cw, ch, pcx - 2.2, pcy, pcx + 3.5, pcy + 4.0, 0.85, pcol);
        draw_segment(dst, cw, ch, pcx + 3.5, pcy - 4.0, pcx + 3.5, pcy + 4.0, 0.85, pcol);

        // Play / Pause button
        let play_bg = if media.playing {
            if hover == ControlHit::MediaPlayPause {
                [30, 148, 255, 245]
            } else {
                [10, 132, 255, 210]
            }
        } else if hover == ControlHit::MediaPlayPause {
            [255, 255, 255, 44]
        } else {
            [255, 255, 255, 24]
        };
        fill_rrect(dst, cw, ch, r_play[0], r_play[1], r_play[2], r_play[3], 14.0, play_bg);
        let mcx = r_play[0] + r_play[2] * 0.5;
        let mcy = r_play[1] + r_play[3] * 0.5;
        if media.playing {
            fill_rrect(dst, cw, ch, mcx - 3.6, mcy - 4.5, 2.4, 9.0, 1.0, [255, 255, 255, 255]);
            fill_rrect(dst, cw, ch, mcx + 1.2, mcy - 4.5, 2.4, 9.0, 1.0, [255, 255, 255, 255]);
        } else {
            draw_segment(dst, cw, ch, mcx - 2.5, mcy - 4.5, mcx + 4.2, mcy, 0.95, [255, 255, 255, 255]);
            draw_segment(dst, cw, ch, mcx + 4.2, mcy, mcx - 2.5, mcy + 4.5, 0.95, [255, 255, 255, 255]);
            draw_segment(dst, cw, ch, mcx - 2.5, mcy - 4.5, mcx - 2.5, mcy + 4.5, 0.95, [255, 255, 255, 255]);
        }

        // Next button (`>|`)
        if hover == ControlHit::MediaNext {
            fill_rrect(dst, cw, ch, r_next[0], r_next[1], r_next[2], r_next[3], 8.0, [255, 255, 255, 32]);
        }
        let ncx = r_next[0] + r_next[2] * 0.5;
        let ncy = r_next[1] + r_next[3] * 0.5;
        draw_segment(dst, cw, ch, ncx + 4.0, ncy - 4.0, ncx + 4.0, ncy + 4.0, 0.85, pcol);
        draw_segment(dst, cw, ch, ncx - 3.5, ncy - 4.0, ncx + 2.2, ncy, 0.85, pcol);
        draw_segment(dst, cw, ch, ncx + 2.2, ncy, ncx - 3.5, ncy + 4.0, 0.85, pcol);
        draw_segment(dst, cw, ch, ncx - 3.5, ncy - 4.0, ncx - 3.5, ncy + 4.0, 0.85, pcol);
    }

    // 4. Volume-Only Interactive Slider Capsule: [Speaker Mute Btn] [-----o-----] [Mixer > Btn]
    let vc = ctrl_vol_card_rect(expanded, has_media);
    fill_rrect(dst, cw, ch, vc[0], vc[1], vc[2], vc[3], 13.0, [255, 255, 255, 16]);
    fill_rrect(dst, cw, ch, vc[0] + 8.0, vc[1], vc[2] - 16.0, 1.0, 0.5, [255, 255, 255, 38]);

    // Left: Mute/Unmute Speaker Button
    let mr = ctrl_vol_mute_rect(expanded, has_media);
    if hover == ControlHit::VolMute {
        fill_rrect(dst, cw, ch, mr[0], mr[1], mr[2], mr[3], 9.0, [255, 255, 255, 26]);
    }
    let mcx = mr[0] + mr[2] * 0.5;
    let mcy = mr[1] + mr[3] * 0.5;
    if sys.muted {
        draw_speaker_icon(dst, cw, ch, mcx - 7.5, mcy, true, [242, 244, 250, 235]);
    } else {
        draw_speaker_icon(dst, cw, ch, mcx - 7.5, mcy, false, [242, 244, 250, 240]);
        if sys.volume_pct > 0 {
            draw_arc(dst, cw, ch, mcx + 0.6, mcy, 3.2, 0.72, -0.78, 0.78, [232, 238, 250, 230]);
        }
        if sys.volume_pct >= 50 {
            draw_arc(dst, cw, ch, mcx + 0.6, mcy, 5.6, 0.72, -0.78, 0.78, [232, 238, 250, 195]);
        }
    }

    // Center: Blue Volume Slider Bar (`-----------`) with crisp circular knob
    let tr = ctrl_vol_track_rect(expanded, has_media);
    let s_hov = hover == ControlHit::VolSlider;
    let vpct = if sys.muted { 0 } else { sys.volume_pct.min(100) };
    fill_rrect(dst, cw, ch, tr[0], tr[1], tr[2], tr[3], 4.0, [255, 255, 255, 34]);
    let vfill = ((vpct as f32 / 100.0) * tr[2]).max(if vpct > 0 { 6.0 } else { 0.0 });
    if vfill > 0.5 {
        fill_rrect(dst, cw, ch, tr[0], tr[1], vfill, tr[3], 4.0, [48, 176, 255, 250]);
        fill_rrect(
            dst,
            cw,
            ch,
            tr[0] + 2.0,
            tr[1] + 1.0,
            (vfill - 4.0).max(2.0),
            2.0,
            1.0,
            [255, 255, 255, 95],
        );
    }
    let knob_cx = tr[0] + (vpct as f32 / 100.0) * tr[2];
    let knob_cy = tr[1] + tr[3] * 0.5;
    let outer_r = if s_hov { 8.5 } else { 7.5 };
    fill_rrect(
        dst,
        cw,
        ch,
        knob_cx - outer_r,
        knob_cy - outer_r,
        outer_r * 2.0,
        outer_r * 2.0,
        outer_r,
        [46, 52, 64, 245],
    );
    let inner_r = if s_hov { 5.2 } else { 4.4 };
    fill_rrect(
        dst,
        cw,
        ch,
        knob_cx - inner_r,
        knob_cy - inner_r,
        inner_r * 2.0,
        inner_r * 2.0,
        inner_r,
        if sys.muted { [160, 168, 184, 255] } else { [64, 186, 255, 255] },
    );

    // Right-most: Additional Volume Settings (Volume Mixer + `>` icon!)
    let xr = ctrl_vol_mixer_rect(expanded, has_media);
    if hover == ControlHit::VolMixer {
        fill_rrect(dst, cw, ch, xr[0], xr[1], xr[2], xr[3], 9.0, [255, 255, 255, 26]);
    }
    draw_vol_mixer_icon(
        dst,
        cw,
        ch,
        xr[0] + xr[2] * 0.5,
        xr[1] + xr[3] * 0.5,
        if hover == ControlHit::VolMixer {
            [252, 254, 255, 255]
        } else {
            [225, 232, 244, 220]
        },
    );

    // 5. Bottom Footer Row: live volume readout on left + Settings Gear (`⚙`) on right!
    let sr = ctrl_settings_rect(expanded, has_media);
    let foot_y = sr[1] - 6.0;
    fill_rrect(dst, cw, ch, px + 14.0, foot_y, pw - 28.0, 1.0, 0.5, [255, 255, 255, 22]);

    let status_txt = if sys.muted {
        "Volume Muted".to_string()
    } else {
        format!("Volume {}%", sys.volume_pct)
    };
    text.draw(
        dst,
        cw,
        ch,
        text.font_reg_11,
        &status_txt,
        (px + 18.0) as i32,
        (sr[1] + 6.0) as i32,
        if sys.muted {
            [255, 130, 120, 235]
        } else {
            [225, 230, 242, 210]
        },
    );

    // Speedometer Speed Test icon right to the left of Settings Gear (`⚙`)
    let sp = ctrl_main_speed_rect(expanded, has_media);
    if hover == ControlHit::SpeedTest {
        fill_rrect(dst, cw, ch, sp[0], sp[1], sp[2], sp[3], 9.0, [255, 255, 255, 28]);
    }
    draw_speedometer_icon(
        dst,
        cw,
        ch,
        sp[0] + sp[2] * 0.5,
        sp[1] + sp[3] * 0.5,
        if hover == ControlHit::SpeedTest {
            [110, 206, 255, 255]
        } else {
            [226, 232, 244, 225]
        },
    );

    if hover == ControlHit::Settings {
        fill_rrect(dst, cw, ch, sr[0], sr[1], sr[2], sr[3], 9.0, [255, 255, 255, 28]);
    }
    draw_gear_icon(
        dst,
        cw,
        ch,
        sr[0] + sr[2] * 0.5,
        sr[1] + sr[3] * 0.5,
        if hover == ControlHit::Settings {
            [252, 254, 255, 255]
        } else {
            [226, 232, 244, 225]
        },
    );
}

// ============================================================================
// Liquid-Glass Custom Calendar, Notes, Focus Session & Clock Format Popup
// ============================================================================

pub const CAL_W: i32 = 356;
pub const CAL_H: i32 = 590;
const CAL_PAD: i32 = 12;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CalendarPage {
    Main,
    Format,
    Calc,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CalendarHit {
    None,
    DndToggle,
    NotificationsBtn,
    FormatBtn,
    TodayBtn,
    PrevMonth,
    NextMonth,
    DayCell(usize), // 0..42
    ReminderToggle(usize),
    ReminderView(usize),
    ReminderEdit(usize),
    ReminderDelete(usize),
    NoteViewBody,
    NoteViewCopy,
    NoteViewEdit,
    NoteViewBack,
    NoteBox,
    ReminderTimeChip,
    NoteSend,
    TimeClear,
    TimeQuick(u32),
    TimeHourMinus,
    TimeHourPlus,
    TimeMinMinus,
    TimeMinPlus,
    TimeDone,
    FocusAutoDnd,
    FocusMinus,
    FocusPlus,
    FocusStartPause,
    FocusReset,
    // Bottom symbol-only Quick Tools row (below Focus)
    ToolCalc,
    ToolColorPicker,
    ToolQuickSnip,
    // Inline Calculator & Units sub-page
    CalcBack,
    CalcKey(usize), // 0..20 keypad buttons
    CalcCopyResult,
    // Format & Reminder Settings sub-page
    FormatBack,
    Toggle24h,
    ToggleSeconds,
    ToggleDay,
    ToggleYear,
    DateFmt(u8), // 0..=4
    ToggleRemPopups,
    ToggleRemChime,
    RemPos(u8),    // 0=Top Center, 1=Bottom Right, 2=Above Dock
    RemSnooze(u8), // 5, 10, 15
    OpenDateTimeSettings,
    OpenNotifSettings,
}

fn cal_hit_rect(x: i32, y: i32, r: [f32; 4]) -> bool {
    let fx = x as f32;
    let fy = y as f32;
    fx >= r[0] && fx <= r[0] + r[2] && fy >= r[1] && fy <= r[1] + r[3]
}

fn cal_dnd_rect() -> [f32; 4] {
    [236.0, 32.0, 28.0, 28.0]
}
fn cal_notif_rect() -> [f32; 4] {
    [270.0, 32.0, 28.0, 28.0]
}
fn cal_fmt_rect() -> [f32; 4] {
    [304.0, 32.0, 28.0, 28.0]
}
fn cal_today_rect() -> [f32; 4] {
    [212.0, 90.0, 52.0, 22.0]
}
fn cal_prev_rect() -> [f32; 4] {
    [272.0, 89.0, 26.0, 24.0]
}
fn cal_next_rect() -> [f32; 4] {
    [304.0, 89.0, 26.0, 24.0]
}
fn cal_cell_rect(idx: usize) -> [f32; 4] {
    let col = (idx % 7) as f32;
    let row = (idx / 7) as f32;
    [24.0 + col * 44.0 + 4.0, 138.0 + row * 30.0 + 2.0, 36.0, 26.0]
}
fn cal_rem_row_rect(vis_row: usize, has_scroll: bool) -> [f32; 4] {
    [
        34.0,
        350.0 + (vis_row as f32) * 24.0,
        if has_scroll { 280.0 } else { 288.0 },
        22.0,
    ]
}
fn cal_rem_check_rect(vis_row: usize) -> [f32; 4] {
    [34.0, 350.0 + (vis_row as f32) * 24.0, 22.0, 22.0]
}
fn cal_rem_edit_rect(vis_row: usize, has_scroll: bool) -> [f32; 4] {
    [
        if has_scroll { 272.0 } else { 280.0 },
        350.0 + (vis_row as f32) * 24.0,
        20.0,
        22.0,
    ]
}
fn cal_rem_del_rect(vis_row: usize, has_scroll: bool) -> [f32; 4] {
    [
        if has_scroll { 292.0 } else { 300.0 },
        350.0 + (vis_row as f32) * 24.0,
        22.0,
        22.0,
    ]
}
fn cal_note_view_body_rect() -> [f32; 4] {
    [34.0, 350.0, 288.0, 48.0]
}
fn cal_note_view_copy_rect() -> [f32; 4] {
    [186.0, 399.0, 42.0, 17.0]
}
fn cal_note_view_edit_rect() -> [f32; 4] {
    [232.0, 399.0, 40.0, 17.0]
}
fn cal_note_view_back_rect() -> [f32; 4] {
    [276.0, 399.0, 42.0, 17.0]
}
fn cal_add_box_rect() -> [f32; 4] {
    [34.0, 424.0, 192.0, 24.0]
}
fn cal_time_chip_rect() -> [f32; 4] {
    [230.0, 424.0, 60.0, 24.0]
}
fn cal_note_send_rect() -> [f32; 4] {
    [294.0, 424.0, 28.0, 24.0]
}
fn cal_tp_quick_rect(idx: usize) -> [f32; 4] {
    // 5 equal chips across x = 34..322 (total 288px: 5 * 54 + 4 * 4.5 = 288)
    [34.0 + (idx as f32) * 58.5, 353.0, 54.0, 22.0]
}
fn cal_tp_h_minus_rect() -> [f32; 4] {
    [34.0, 385.0, 24.0, 26.0]
}
fn cal_tp_h_plus_rect() -> [f32; 4] {
    [104.0, 385.0, 24.0, 26.0]
}
fn cal_tp_m_minus_rect() -> [f32; 4] {
    [142.0, 385.0, 24.0, 26.0]
}
fn cal_tp_m_plus_rect() -> [f32; 4] {
    [212.0, 385.0, 24.0, 26.0]
}
fn cal_tp_done_rect() -> [f32; 4] {
    [276.0, 385.0, 46.0, 26.0]
}
fn cal_focus_autodnd_rect() -> [f32; 4] {
    [254.0, 470.0, 68.0, 18.0]
}
fn cal_focus_minus_rect() -> [f32; 4] {
    [34.0, 492.0, 24.0, 22.0]
}
fn cal_focus_plus_rect() -> [f32; 4] {
    [126.0, 492.0, 24.0, 22.0]
}
fn cal_focus_start_rect() -> [f32; 4] {
    [194.0, 492.0, 68.0, 22.0]
}
fn cal_focus_reset_rect() -> [f32; 4] {
    [268.0, 492.0, 54.0, 22.0]
}
fn cal_tool_rect(idx: usize) -> [f32; 4] {
    // 3 compact centered symbol-only icon buttons (`42x26`, 10px gap -> 146px total centered in 356px)
    [105.0 + (idx as f32) * 52.0, 531.0, 42.0, 26.0]
}
fn cal_calc_key_rect(idx: usize) -> [f32; 4] {
    let col = (idx % 4) as f32;
    let row = (idx / 4) as f32;
    // 4 cols x 5 rows across x = 24..332 (4 * 72 + 3 * 6.67 = 308), y = 194..518
    [24.0 + col * 78.6, 194.0 + row * 64.0, 72.0, 56.0]
}
fn cal_calc_copy_rect() -> [f32; 4] {
    [24.0, 526.0, 308.0, 34.0]
}
fn cal_calc_display_rect() -> [f32; 4] {
    [24.0, 66.0, 308.0, 98.0]
}

// Format & Reminder Settings sub-page layout rectangles
fn cal_fmt_back_rect() -> [f32; 4] {
    [24.0, 24.0, 28.0, 26.0]
}
fn cal_fmt_toggle_rect(i: usize) -> [f32; 4] {
    let col = (i % 2) as f32;
    let row = (i / 2) as f32;
    [24.0 + col * 158.0, 117.0 + row * 38.0, 150.0, 32.0]
}
fn cal_fmt_style_rect(i: u8) -> [f32; 4] {
    match i {
        0 => [24.0, 213.0, 98.0, 24.0],
        1 => [129.0, 213.0, 98.0, 24.0],
        2 => [234.0, 213.0, 98.0, 24.0],
        3 => [24.0, 243.0, 120.0, 24.0],
        _ => [152.0, 243.0, 180.0, 24.0],
    }
}
fn cal_fmt_rem_popups_rect() -> [f32; 4] {
    [24.0, 307.0, 308.0, 34.0]
}
fn cal_fmt_rem_chime_rect() -> [f32; 4] {
    [24.0, 347.0, 308.0, 34.0]
}
fn cal_fmt_rem_pos_rect(i: u8) -> [f32; 4] {
    [24.0 + (i as f32) * 105.0, 405.0, 98.0, 24.0]
}
fn cal_fmt_rem_snooze_rect(i: usize) -> [f32; 4] {
    [24.0 + (i as f32) * 105.0, 453.0, 98.0, 24.0]
}
fn cal_fmt_dt_settings_rect() -> [f32; 4] {
    [24.0, 499.0, 150.0, 32.0]
}
fn cal_fmt_notif_settings_rect() -> [f32; 4] {
    [182.0, 499.0, 150.0, 32.0]
}

pub fn calendar_popup_hit_test(
    x: i32,
    y: i32,
    page: CalendarPage,
    rem_count: usize,
    rem_scroll: usize,
    time_picker_open: bool,
    note_view_open: bool,
) -> CalendarHit {
    match page {
        CalendarPage::Main => {
            if cal_hit_rect(x, y, cal_dnd_rect()) {
                return CalendarHit::DndToggle;
            }
            if cal_hit_rect(x, y, cal_notif_rect()) {
                return CalendarHit::NotificationsBtn;
            }
            if cal_hit_rect(x, y, cal_fmt_rect()) {
                return CalendarHit::FormatBtn;
            }
            if cal_hit_rect(x, y, cal_today_rect()) {
                return CalendarHit::TodayBtn;
            }
            if cal_hit_rect(x, y, cal_prev_rect()) {
                return CalendarHit::PrevMonth;
            }
            if cal_hit_rect(x, y, cal_next_rect()) {
                return CalendarHit::NextMonth;
            }
            for i in 0..42 {
                if cal_hit_rect(x, y, cal_cell_rect(i)) {
                    return CalendarHit::DayCell(i);
                }
            }
            if time_picker_open {
                if cal_hit_rect(x, y, cal_tp_quick_rect(0)) {
                    return CalendarHit::TimeClear;
                }
                for (i, mins) in [5u32, 15, 30, 60].iter().enumerate() {
                    if cal_hit_rect(x, y, cal_tp_quick_rect(i + 1)) {
                        return CalendarHit::TimeQuick(*mins);
                    }
                }
                if cal_hit_rect(x, y, cal_tp_h_minus_rect()) {
                    return CalendarHit::TimeHourMinus;
                }
                if cal_hit_rect(x, y, cal_tp_h_plus_rect()) {
                    return CalendarHit::TimeHourPlus;
                }
                if cal_hit_rect(x, y, cal_tp_m_minus_rect()) {
                    return CalendarHit::TimeMinMinus;
                }
                if cal_hit_rect(x, y, cal_tp_m_plus_rect()) {
                    return CalendarHit::TimeMinPlus;
                }
                if cal_hit_rect(x, y, cal_tp_done_rect()) {
                    return CalendarHit::TimeDone;
                }
            } else if note_view_open {
                if cal_hit_rect(x, y, cal_note_view_copy_rect()) {
                    return CalendarHit::NoteViewCopy;
                }
                if cal_hit_rect(x, y, cal_note_view_edit_rect()) {
                    return CalendarHit::NoteViewEdit;
                }
                if cal_hit_rect(x, y, cal_note_view_back_rect()) {
                    return CalendarHit::NoteViewBack;
                }
                if cal_hit_rect(x, y, cal_note_view_body_rect()) {
                    return CalendarHit::NoteViewBody;
                }
            } else {
                let has_scroll = rem_count > 3;
                let max_scroll = rem_count.saturating_sub(3);
                let scroll = rem_scroll.min(max_scroll);
                let visible = rem_count.saturating_sub(scroll).min(3);
                for vi in 0..visible {
                    let real_idx = scroll + vi;
                    if cal_hit_rect(x, y, cal_rem_del_rect(vi, has_scroll)) {
                        return CalendarHit::ReminderDelete(real_idx);
                    }
                    if cal_hit_rect(x, y, cal_rem_edit_rect(vi, has_scroll)) {
                        return CalendarHit::ReminderEdit(real_idx);
                    }
                    if cal_hit_rect(x, y, cal_rem_check_rect(vi)) {
                        return CalendarHit::ReminderToggle(real_idx);
                    }
                    if cal_hit_rect(x, y, cal_rem_row_rect(vi, has_scroll)) {
                        return CalendarHit::ReminderView(real_idx);
                    }
                }
            }
            if cal_hit_rect(x, y, cal_add_box_rect()) {
                return CalendarHit::NoteBox;
            }
            if cal_hit_rect(x, y, cal_time_chip_rect()) {
                return CalendarHit::ReminderTimeChip;
            }
            if cal_hit_rect(x, y, cal_note_send_rect()) {
                return CalendarHit::NoteSend;
            }
            if cal_hit_rect(x, y, cal_focus_autodnd_rect()) {
                return CalendarHit::FocusAutoDnd;
            }
            if cal_hit_rect(x, y, cal_focus_minus_rect()) {
                return CalendarHit::FocusMinus;
            }
            if cal_hit_rect(x, y, cal_focus_plus_rect()) {
                return CalendarHit::FocusPlus;
            }
            if cal_hit_rect(x, y, cal_focus_start_rect()) {
                return CalendarHit::FocusStartPause;
            }
            if cal_hit_rect(x, y, cal_focus_reset_rect()) {
                return CalendarHit::FocusReset;
            }
            if cal_hit_rect(x, y, cal_tool_rect(0)) {
                return CalendarHit::ToolCalc;
            }
            if cal_hit_rect(x, y, cal_tool_rect(1)) {
                return CalendarHit::ToolColorPicker;
            }
            if cal_hit_rect(x, y, cal_tool_rect(2)) {
                return CalendarHit::ToolQuickSnip;
            }
            CalendarHit::None
        }
        CalendarPage::Calc => {
            if cal_hit_rect(x, y, cal_fmt_back_rect()) {
                return CalendarHit::CalcBack;
            }
            if cal_hit_rect(x, y, cal_calc_copy_rect()) || cal_hit_rect(x, y, cal_calc_display_rect()) {
                return CalendarHit::CalcCopyResult;
            }
            for i in 0..20 {
                if cal_hit_rect(x, y, cal_calc_key_rect(i)) {
                    return CalendarHit::CalcKey(i);
                }
            }
            CalendarHit::None
        }
        CalendarPage::Format => {
            if cal_hit_rect(x, y, cal_fmt_back_rect()) {
                return CalendarHit::FormatBack;
            }
            if cal_hit_rect(x, y, cal_fmt_toggle_rect(0)) {
                return CalendarHit::Toggle24h;
            }
            if cal_hit_rect(x, y, cal_fmt_toggle_rect(1)) {
                return CalendarHit::ToggleSeconds;
            }
            if cal_hit_rect(x, y, cal_fmt_toggle_rect(2)) {
                return CalendarHit::ToggleDay;
            }
            if cal_hit_rect(x, y, cal_fmt_toggle_rect(3)) {
                return CalendarHit::ToggleYear;
            }
            for i in 0u8..=4 {
                if cal_hit_rect(x, y, cal_fmt_style_rect(i)) {
                    return CalendarHit::DateFmt(i);
                }
            }
            if cal_hit_rect(x, y, cal_fmt_rem_popups_rect()) {
                return CalendarHit::ToggleRemPopups;
            }
            if cal_hit_rect(x, y, cal_fmt_rem_chime_rect()) {
                return CalendarHit::ToggleRemChime;
            }
            for i in 0u8..=2 {
                if cal_hit_rect(x, y, cal_fmt_rem_pos_rect(i)) {
                    return CalendarHit::RemPos(i);
                }
            }
            for (i, mins) in [5u8, 10, 15].iter().enumerate() {
                if cal_hit_rect(x, y, cal_fmt_rem_snooze_rect(i)) {
                    return CalendarHit::RemSnooze(*mins);
                }
            }
            if cal_hit_rect(x, y, cal_fmt_dt_settings_rect()) {
                return CalendarHit::OpenDateTimeSettings;
            }
            if cal_hit_rect(x, y, cal_fmt_notif_settings_rect()) {
                return CalendarHit::OpenNotifSettings;
            }
            CalendarHit::None
        }
    }
}

/// Crisp anti-aliased notification bell icon for opening native Windows Notifications (`Win+N`) & Reminder Alerts.
fn draw_bell_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    // Dome arc + flared bell sides + base rim + clapper dot
    draw_arc(dst, cw, ch, cx, cy - 1.5, 4.2, 0.85, -PI, 0.0, col);
    draw_segment(dst, cw, ch, cx - 4.2, cy - 1.5, cx - 5.2, cy + 3.4, 0.85, col);
    draw_segment(dst, cw, ch, cx + 4.2, cy - 1.5, cx + 5.2, cy + 3.4, 0.85, col);
    draw_segment(dst, cw, ch, cx - 6.0, cy + 3.6, cx + 6.0, cy + 3.6, 0.88, col);
    draw_segment(dst, cw, ch, cx, cy - 6.4, cx, cy - 5.6, 0.85, col);
    fill_rrect(dst, cw, ch, cx - 1.4, cy + 4.8, 2.8, 2.1, 1.0, col);
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn render_calendar_popup(
    dst: &mut [u8],
    page: CalendarPage,
    view_year: i32,
    view_month: u32,
    today: Ymd,
    selected: Ymd,
    hero_time: &str,
    sys: &SysSnapshot,
    clock_fmt: ClockFormat,
    notes: &CalendarNotes,
    rem_scroll: usize,
    picked_time: Option<(u8, u8)>,
    time_picker_open: bool,
    expanded_note_id: Option<u64>,
    editing_note_id: Option<u64>,
    note_editing: bool,
    note_select_all: bool,
    note_draft: &str,
    copied_toast: bool,
    focus: &FocusTimer,
    focus_auto_dnd: bool,
    rem_popups: bool,
    rem_chime: bool,
    rem_pos: u8,
    rem_snooze: u8,
    calc_expr: &str,
    calc_result: Option<&str>,
    calc_copied: bool,
    hover: CalendarHit,
    text: &TextPainter,
) {
    let cw = CAL_W;
    let ch = CAL_H;
    let px = CAL_PAD as f32;
    let py = CAL_PAD as f32;
    let pw = (cw - CAL_PAD * 2) as f32;
    let ph = (ch - CAL_PAD * 2) as f32;

    // 1. Shared cached obsidian Liquid-Glass card (zero extra blur RAM!)
    blit_cached_liquid_glass_panel(&POPUP_GLASS_CACHE, dst, cw, ch, px, py, pw, ph, 20.0, 0.92);

    match page {
        CalendarPage::Main => {
            // 2. Hero Live Clock + Full Date + 3 Quick Action Buttons (DND, Notifications, Settings)
            text.draw(
                dst,
                cw,
                ch,
                text.font_hero_26,
                hero_time,
                26,
                23,
                [248, 249, 252, 255],
            );
            let full_date = format!(
                "{}, {} {}, {}",
                weekday_full_name(today.weekday()),
                month_short_name(today.month),
                today.day,
                today.year
            );
            text.draw(
                dst,
                cw,
                ch,
                text.font_reg_11,
                &full_date,
                27,
                55,
                [188, 200, 222, 215],
            );

            // Top-right button 1: Do Not Disturb Moon
            let r_dnd = cal_dnd_rect();
            let dnd_bg = if sys.dnd_on {
                if hover == CalendarHit::DndToggle {
                    [146, 98, 255, 130]
                } else {
                    [130, 82, 245, 96]
                }
            } else if hover == CalendarHit::DndToggle {
                [255, 255, 255, 36]
            } else {
                [255, 255, 255, 16]
            };
            fill_rrect(dst, cw, ch, r_dnd[0], r_dnd[1], r_dnd[2], r_dnd[3], 9.0, dnd_bg);
            draw_sleep_moon_icon(
                dst,
                cw,
                ch,
                r_dnd[0] + r_dnd[2] * 0.5,
                r_dnd[1] + r_dnd[3] * 0.5,
                if sys.dnd_on {
                    [236, 224, 255, 255]
                } else {
                    [218, 224, 238, 220]
                },
            );

            // Top-right button 2: Windows Notifications (Win+N)
            let r_notif = cal_notif_rect();
            fill_rrect(
                dst,
                cw,
                ch,
                r_notif[0],
                r_notif[1],
                r_notif[2],
                r_notif[3],
                9.0,
                if hover == CalendarHit::NotificationsBtn {
                    [255, 255, 255, 36]
                } else {
                    [255, 255, 255, 16]
                },
            );
            draw_bell_icon(
                dst,
                cw,
                ch,
                r_notif[0] + r_notif[2] * 0.5,
                r_notif[1] + r_notif[3] * 0.5,
                if hover == CalendarHit::NotificationsBtn {
                    [252, 254, 255, 255]
                } else {
                    [220, 226, 240, 225]
                },
            );

            // Top-right button 3: Clock & Reminder Settings Gear
            let r_fmt = cal_fmt_rect();
            fill_rrect(
                dst,
                cw,
                ch,
                r_fmt[0],
                r_fmt[1],
                r_fmt[2],
                r_fmt[3],
                9.0,
                if hover == CalendarHit::FormatBtn {
                    [255, 255, 255, 36]
                } else {
                    [255, 255, 255, 16]
                },
            );
            draw_gear_icon(
                dst,
                cw,
                ch,
                r_fmt[0] + r_fmt[2] * 0.5,
                r_fmt[1] + r_fmt[3] * 0.5,
                if hover == CalendarHit::FormatBtn {
                    [252, 254, 255, 255]
                } else {
                    [220, 226, 240, 225]
                },
            );

            // Subtle header divider
            fill_rrect(dst, cw, ch, 24.0, 80.0, 308.0, 1.0, 0.5, [255, 255, 255, 24]);

            // 3. Month Navigation Row (`December 2026` + `Today` + `<` `>`)
            let month_title = format!("{} {}", month_full_name(view_month), view_year);
            text.draw(
                dst,
                cw,
                ch,
                text.font_bold_13,
                &month_title,
                26,
                92,
                [245, 247, 252, 255],
            );

            let away_from_today =
                view_year != today.year || view_month != today.month || selected != today;
            let r_today = cal_today_rect();
            let today_bg = if hover == CalendarHit::TodayBtn {
                if away_from_today {
                    [10, 132, 255, 160]
                } else {
                    [255, 255, 255, 34]
                }
            } else if away_from_today {
                [10, 132, 255, 92]
            } else {
                [255, 255, 255, 14]
            };
            fill_rrect(
                dst,
                cw,
                ch,
                r_today[0],
                r_today[1],
                r_today[2],
                r_today[3],
                11.0,
                today_bg,
            );
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_small_10,
                "Today",
                r_today[0] + r_today[2] * 0.5,
                r_today[1] as i32 + 4,
                if away_from_today {
                    [236, 246, 255, 255]
                } else {
                    [198, 206, 220, 195]
                },
            );

            let r_prev = cal_prev_rect();
            fill_rrect(
                dst,
                cw,
                ch,
                r_prev[0],
                r_prev[1],
                r_prev[2],
                r_prev[3],
                8.0,
                if hover == CalendarHit::PrevMonth {
                    [255, 255, 255, 36]
                } else {
                    [255, 255, 255, 14]
                },
            );
            let pcx = r_prev[0] + r_prev[2] * 0.5;
            let pcy = r_prev[1] + r_prev[3] * 0.5;
            draw_segment(dst, cw, ch, pcx + 2.0, pcy - 4.0, pcx - 2.2, pcy, 0.9, [238, 242, 250, 235]);
            draw_segment(dst, cw, ch, pcx - 2.2, pcy, pcx + 2.0, pcy + 4.0, 0.9, [238, 242, 250, 235]);

            let r_next = cal_next_rect();
            fill_rrect(
                dst,
                cw,
                ch,
                r_next[0],
                r_next[1],
                r_next[2],
                r_next[3],
                8.0,
                if hover == CalendarHit::NextMonth {
                    [255, 255, 255, 36]
                } else {
                    [255, 255, 255, 14]
                },
            );
            let ncx = r_next[0] + r_next[2] * 0.5;
            let ncy = r_next[1] + r_next[3] * 0.5;
            draw_segment(dst, cw, ch, ncx - 2.0, ncy - 4.0, ncx + 2.2, ncy, 0.9, [238, 242, 250, 235]);
            draw_segment(dst, cw, ch, ncx + 2.2, ncy, ncx - 2.0, ncy + 4.0, 0.9, [238, 242, 250, 235]);

            // 4. Weekday Headers (Su Mo Tu We Th Fr Sa)
            const DOW: [&str; 7] = ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"];
            for (c, lbl) in DOW.iter().enumerate() {
                let cx = 24.0 + (c as f32) * 44.0 + 22.0;
                text.draw_centered(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    lbl,
                    cx,
                    121,
                    if c == 0 || c == 6 {
                        [150, 178, 224, 185]
                    } else {
                        [180, 188, 206, 175]
                    },
                );
            }

            // 5. 6x7 Interactive Calendar Grid
            let cells = build_month_grid(view_year, view_month);
            for (i, cell) in cells.iter().enumerate() {
                let r = cal_cell_rect(i);
                let is_today = cell.ymd == today;
                let is_sel = cell.ymd == selected;
                let is_hov = hover == CalendarHit::DayCell(i);
                let (has_rem, all_done) = notes.dot_state(cell.ymd);

                if is_today {
                    fill_rrect(
                        dst,
                        cw,
                        ch,
                        r[0],
                        r[1],
                        r[2],
                        r[3],
                        9.0,
                        if is_hov {
                            [30, 148, 255, 255]
                        } else {
                            [10, 132, 255, 235]
                        },
                    );
                } else if is_sel {
                    fill_rrect(dst, cw, ch, r[0], r[1], r[2], r[3], 9.0, [10, 132, 255, 76]);
                    fill_rrect(
                        dst,
                        cw,
                        ch,
                        r[0] + 6.0,
                        r[1],
                        r[2] - 12.0,
                        1.0,
                        0.5,
                        [120, 200, 255, 165],
                    );
                } else if is_hov {
                    fill_rrect(dst, cw, ch, r[0], r[1], r[2], r[3], 9.0, [255, 255, 255, 28]);
                }

                let mut num_buf = String::with_capacity(4);
                let _ = write!(&mut num_buf, "{}", cell.ymd.day);
                let fg = if is_today {
                    [255, 255, 255, 255]
                } else if is_sel {
                    [236, 246, 255, 255]
                } else if cell.in_current_month {
                    [238, 241, 248, 235]
                } else {
                    [155, 162, 178, 105]
                };
                text.draw_centered(
                    dst,
                    cw,
                    ch,
                    text.font_reg_11,
                    &num_buf,
                    r[0] + r[2] * 0.5,
                    r[1] as i32 + 3,
                    fg,
                );

                if has_rem {
                    let dot_col = if all_done {
                        [72, 232, 128, 255]
                    } else if is_today {
                        [255, 240, 160, 255]
                    } else {
                        [96, 214, 255, 245]
                    };
                    fill_rrect(
                        dst,
                        cw,
                        ch,
                        r[0] + r[2] * 0.5 - 1.75,
                        r[1] + r[3] - 6.0,
                        3.5,
                        3.5,
                        1.75,
                        dot_col,
                    );
                }
            }

            // 6. Unlimited Scrollable Timed Reminders Card (`y = 324..456`, height 132)
            fill_rrect(dst, cw, ch, 24.0, 324.0, 308.0, 132.0, 14.0, [255, 255, 255, 15]);
            fill_rrect(dst, cw, ch, 34.0, 324.0, 288.0, 1.0, 0.5, [255, 255, 255, 34]);

            let sel_hdr = format!(
                "{} {}, {}",
                month_short_name(selected.month),
                selected.day,
                selected.year
            );
            text.draw(
                dst,
                cw,
                ch,
                text.font_semi_12,
                &sel_hdr,
                35,
                331,
                [242, 245, 252, 245],
            );

            let rems = notes.list(selected);
            let max_scroll = rems.len().saturating_sub(3);
            let scroll = rem_scroll.min(max_scroll);

            let diff_txt = date_diff_label(selected, today);
            let (dw, _) = text.measure(text.font_small_10, &diff_txt);
            let pill_w = (dw as f32 + 14.0).clamp(44.0, 124.0);
            let pill_x = 322.0 - pill_w;
            fill_rrect(
                dst,
                cw,
                ch,
                pill_x,
                330.0,
                pill_w,
                16.0,
                8.0,
                if selected == today {
                    [10, 132, 255, 72]
                } else {
                    [255, 255, 255, 22]
                },
            );
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_small_10,
                &diff_txt,
                pill_x + pill_w * 0.5,
                331,
                if selected == today {
                    [146, 212, 255, 255]
                } else {
                    [210, 218, 234, 225]
                },
            );

            // Green "Copied!" toast badge OR scroll indicator pill (`1-3/5`)
            if copied_toast {
                let c_w = 52.0f32;
                let c_x = pill_x - c_w - 6.0;
                fill_rrect(dst, cw, ch, c_x, 330.0, c_w, 16.0, 8.0, [48, 209, 88, 92]);
                text.draw_centered(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    "Copied!",
                    c_x + c_w * 0.5,
                    331,
                    [170, 250, 192, 255],
                );
            } else if !time_picker_open && expanded_note_id.is_none() && rems.len() > 3 {
                let end_i = (scroll + 3).min(rems.len());
                let sc_lbl = format!("{}-{}/{}", scroll + 1, end_i, rems.len());
                let (sw, _) = text.measure(text.font_small_10, &sc_lbl);
                let sx = pill_x - (sw as f32) - 10.0;
                text.draw(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    &sc_lbl,
                    sx as i32,
                    331,
                    [156, 174, 206, 200],
                );
            }

            if time_picker_open {
                // Flexible Inline Time Picker (`y = 350..418`): quick presets + exact Hour:Min steppers
                let quick_labels = ["Off", "+5m", "+15m", "+30m", "+1h"];
                let quick_hits = [
                    CalendarHit::TimeClear,
                    CalendarHit::TimeQuick(5),
                    CalendarHit::TimeQuick(15),
                    CalendarHit::TimeQuick(30),
                    CalendarHit::TimeQuick(60),
                ];
                for i in 0..5 {
                    let qr = cal_tp_quick_rect(i);
                    let is_hov = hover == quick_hits[i];
                    let is_off = i == 0 && picked_time.is_none();
                    let qbg = if is_off {
                        [255, 255, 255, if is_hov { 36 } else { 26 }]
                    } else if is_hov {
                        [10, 132, 255, 110]
                    } else {
                        [255, 255, 255, 14]
                    };
                    fill_rrect(dst, cw, ch, qr[0], qr[1], qr[2], qr[3], 7.0, qbg);
                    text.draw_centered(
                        dst,
                        cw,
                        ch,
                        text.font_small_10,
                        quick_labels[i],
                        qr[0] + qr[2] * 0.5,
                        qr[1] as i32 + 4,
                        if is_hov || is_off {
                            [248, 250, 255, 250]
                        } else {
                            [204, 214, 232, 225]
                        },
                    );
                }

                // Exact Hour & Minute stepper row (`y = 385..411`)
                let (hh, mm) = picked_time.unwrap_or((9, 0));
                let step_btn = |dst: &mut [u8], r: [f32; 4], sym: &str, hov: bool| {
                    fill_rrect(
                        dst,
                        cw,
                        ch,
                        r[0],
                        r[1],
                        r[2],
                        r[3],
                        7.0,
                        if hov {
                            [255, 255, 255, 34]
                        } else {
                            [255, 255, 255, 16]
                        },
                    );
                    text.draw_centered(
                        dst,
                        cw,
                        ch,
                        text.font_semi_12,
                        sym,
                        r[0] + r[2] * 0.5,
                        r[1] as i32 + 5,
                        [242, 246, 255, 245],
                    );
                };
                step_btn(dst, cal_tp_h_minus_rect(), "-", hover == CalendarHit::TimeHourMinus);
                step_btn(dst, cal_tp_h_plus_rect(), "+", hover == CalendarHit::TimeHourPlus);
                step_btn(dst, cal_tp_m_minus_rect(), "-", hover == CalendarHit::TimeMinMinus);
                step_btn(dst, cal_tp_m_plus_rect(), "+", hover == CalendarHit::TimeMinPlus);

                // Hour value readout box (`x = 61..101`)
                fill_rrect(dst, cw, ch, 61.0, 385.0, 40.0, 26.0, 7.0, [255, 255, 255, 11]);
                let h_disp = if clock_fmt.use_24h {
                    format!("{hh:02}")
                } else {
                    let h12 = match hh % 12 {
                        0 => 12,
                        v => v,
                    };
                    format!("{h12:02}")
                };
                text.draw_centered(dst, cw, ch, text.font_semi_12, &h_disp, 81.0, 390, [248, 250, 255, 255]);
                // Colon separator
                text.draw_centered(dst, cw, ch, text.font_semi_12, ":", 135.0, 389, [196, 208, 228, 215]);
                // Minute value readout box (`x = 169..209`)
                fill_rrect(dst, cw, ch, 169.0, 385.0, 40.0, 26.0, 7.0, [255, 255, 255, 11]);
                let m_disp = format!("{mm:02}");
                text.draw_centered(dst, cw, ch, text.font_semi_12, &m_disp, 189.0, 390, [248, 250, 255, 255]);

                // AM/PM indicator when in 12h mode (`x = 240..272`)
                if !clock_fmt.use_24h {
                    let ampm = if hh >= 12 { "PM" } else { "AM" };
                    text.draw_centered(dst, cw, ch, text.font_small_10, ampm, 256.0, 392, [154, 212, 255, 235]);
                } else {
                    text.draw_centered(dst, cw, ch, text.font_small_10, "24h", 256.0, 392, [156, 174, 206, 185]);
                }

                // `OK` button (`x = 276..322`)
                let dr = cal_tp_done_rect();
                let d_hov = hover == CalendarHit::TimeDone;
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    dr[0],
                    dr[1],
                    dr[2],
                    dr[3],
                    7.0,
                    if d_hov {
                        [32, 152, 255, 245]
                    } else {
                        [10, 132, 255, 205]
                    },
                );
                text.draw_centered(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    "OK",
                    dr[0] + dr[2] * 0.5,
                    dr[1] as i32 + 6,
                    [255, 255, 255, 255],
                );
            } else if let Some(exp_rem) =
                expanded_note_id.and_then(|eid| rems.iter().find(|r| r.id == eid))
            {
                // Expanded Multi-Line Full-Text Note Reader (`y = 350..418`)
                fill_rrect(dst, cw, ch, 34.0, 350.0, 288.0, 68.0, 9.0, [255, 255, 255, 14]);
                fill_rrect(dst, cw, ch, 42.0, 350.0, 272.0, 1.0, 0.5, [255, 255, 255, 30]);

                // Word-wrap full note cleanly onto up to 3 lines (`max_w = 272 px`)
                let mut lines: Vec<String> = Vec::with_capacity(3);
                let mut cur = String::new();
                for word in exp_rem.text.split_whitespace() {
                    if lines.len() >= 3 {
                        break;
                    }
                    let cand = if cur.is_empty() {
                        word.to_string()
                    } else {
                        format!("{cur} {word}")
                    };
                    if text.measure(text.font_reg_11, &cand).0 <= 272 {
                        cur = cand;
                    } else if !cur.is_empty() {
                        lines.push(std::mem::take(&mut cur));
                        if lines.len() >= 3 {
                            break;
                        }
                        if text.measure(text.font_reg_11, word).0 <= 272 {
                            cur = word.to_string();
                        } else {
                            // Break very long continuous token character-by-character
                            for ch_c in word.chars() {
                                let mut next = cur.clone();
                                next.push(ch_c);
                                if text.measure(text.font_reg_11, &next).0 > 272 && !cur.is_empty() {
                                    lines.push(std::mem::take(&mut cur));
                                    if lines.len() >= 3 {
                                        break;
                                    }
                                    cur.push(ch_c);
                                } else {
                                    cur = next;
                                }
                            }
                        }
                    } else {
                        for ch_c in word.chars() {
                            let mut next = cur.clone();
                            next.push(ch_c);
                            if text.measure(text.font_reg_11, &next).0 > 272 && !cur.is_empty() {
                                lines.push(std::mem::take(&mut cur));
                                if lines.len() >= 3 {
                                    break;
                                }
                                cur.push(ch_c);
                            } else {
                                cur = next;
                            }
                        }
                    }
                }
                if !cur.is_empty() && lines.len() < 3 {
                    lines.push(cur);
                }
                for (li, ln) in lines.iter().take(3).enumerate() {
                    text.draw_clipped(
                        dst,
                        cw,
                        ch,
                        text.font_reg_11,
                        ln,
                        42,
                        353 + (li as i32) * 14,
                        272,
                        if exp_rem.done {
                            [168, 178, 196, 175]
                        } else {
                            [244, 248, 255, 250]
                        },
                    );
                }

                // Bottom action strip inside reader: optional time pill on left + Copy / Edit / Back on right
                if let Some(hm) = exp_rem.time_hm {
                    let tm_lbl = format_hm(hm, clock_fmt.use_24h);
                    let (tw, _) = text.measure(text.font_small_10, &tm_lbl);
                    let bw = (tw as f32 + 12.0).clamp(40.0, 74.0);
                    fill_rrect(dst, cw, ch, 40.0, 399.0, bw, 16.0, 6.0, [10, 132, 255, 76]);
                    text.draw_centered(
                        dst,
                        cw,
                        ch,
                        text.font_small_10,
                        &tm_lbl,
                        40.0 + bw * 0.5,
                        400,
                        [154, 218, 255, 255],
                    );
                } else {
                    text.draw(
                        dst,
                        cw,
                        ch,
                        text.font_small_10,
                        "Double-click to copy",
                        42,
                        401,
                        [146, 160, 184, 155],
                    );
                }

                for (hit_k, r, lbl, accent) in [
                    (CalendarHit::NoteViewCopy, cal_note_view_copy_rect(), "Copy", false),
                    (CalendarHit::NoteViewEdit, cal_note_view_edit_rect(), "Edit", true),
                    (CalendarHit::NoteViewBack, cal_note_view_back_rect(), "Back", false),
                ] {
                    let hov = hover == hit_k;
                    let bg = if accent {
                        if hov { [32, 152, 255, 230] } else { [10, 132, 255, 165] }
                    } else if hov {
                        [255, 255, 255, 36]
                    } else {
                        [255, 255, 255, 18]
                    };
                    fill_rrect(dst, cw, ch, r[0], r[1], r[2], r[3], 6.0, bg);
                    text.draw_centered(
                        dst,
                        cw,
                        ch,
                        text.font_small_10,
                        lbl,
                        r[0] + r[2] * 0.5,
                        r[1] as i32 + 2,
                        if accent || hov {
                            [255, 255, 255, 255]
                        } else {
                            [214, 224, 240, 230]
                        },
                    );
                }
            } else if rems.is_empty() {
                text.draw_centered(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    "No reminders yet · type below or pick a time",
                    cw as f32 * 0.5,
                    379,
                    [168, 178, 198, 145],
                );
            } else {
                let has_scroll = rems.len() > 3;
                for (vi, rem) in rems.iter().skip(scroll).take(3).enumerate() {
                    let real_idx = scroll + vi;
                    let rr = cal_rem_row_rect(vi, has_scroll);
                    let is_editing_this = editing_note_id == Some(rem.id);
                    let is_hov = hover == CalendarHit::ReminderToggle(real_idx)
                        || hover == CalendarHit::ReminderView(real_idx);
                    fill_rrect(
                        dst,
                        cw,
                        ch,
                        rr[0],
                        rr[1],
                        rr[2],
                        rr[3],
                        7.0,
                        if is_editing_this {
                            [48, 209, 88, 36]
                        } else if is_hov {
                            [255, 255, 255, 24]
                        } else {
                            [255, 255, 255, 11]
                        },
                    );
                    // Crisp rounded checkbox
                    let cbx = rr[0] + 6.0;
                    let cby = rr[1] + 5.0;
                    if rem.done {
                        fill_rrect(dst, cw, ch, cbx, cby, 12.0, 12.0, 4.0, [52, 211, 108, 235]);
                        draw_segment(dst, cw, ch, cbx + 3.0, cby + 6.2, cbx + 5.2, cby + 8.6, 0.85, [16, 24, 20, 255]);
                        draw_segment(dst, cw, ch, cbx + 5.2, cby + 8.6, cbx + 9.2, cby + 3.6, 0.85, [16, 24, 20, 255]);
                    } else {
                        fill_rrect(dst, cw, ch, cbx, cby, 12.0, 12.0, 4.0, [255, 255, 255, 30]);
                        fill_rrect(dst, cw, ch, cbx + 1.5, cby + 1.5, 9.0, 9.0, 3.0, [24, 28, 36, 220]);
                    }

                    // Optional timed alarm badge pill
                    let mut text_x = rr[0] as i32 + 24;
                    if let Some(hm) = rem.time_hm {
                        let tm_lbl = format_hm(hm, clock_fmt.use_24h);
                        let (tw, _) = text.measure(text.font_small_10, &tm_lbl);
                        let bw = (tw as f32 + 10.0).clamp(36.0, 68.0);
                        let bx = rr[0] + 22.0;
                        let by = rr[1] + 3.0;
                        fill_rrect(
                            dst,
                            cw,
                            ch,
                            bx,
                            by,
                            bw,
                            16.0,
                            6.0,
                            if rem.done {
                                [255, 255, 255, 16]
                            } else {
                                [10, 132, 255, 76]
                            },
                        );
                        text.draw_centered(
                            dst,
                            cw,
                            ch,
                            text.font_small_10,
                            &tm_lbl,
                            bx + bw * 0.5,
                            by as i32 + 1,
                            if rem.done {
                                [160, 170, 188, 165]
                            } else {
                                [154, 218, 255, 255]
                            },
                        );
                        text_x = (bx + bw + 6.0) as i32;
                    }

                    let edit_left = if has_scroll { 269 } else { 277 };
                    let max_text_w = (edit_left - text_x).max(40);
                    text.draw_clipped(
                        dst,
                        cw,
                        ch,
                        text.font_reg_11,
                        &rem.text,
                        text_x,
                        rr[1] as i32 + 3,
                        max_text_w,
                        if rem.done {
                            [158, 168, 186, 155]
                        } else {
                            [238, 243, 252, 242]
                        },
                    );

                    // Pencil Edit button right next to `x`
                    let re = cal_rem_edit_rect(vi, has_scroll);
                    let e_hov = hover == CalendarHit::ReminderEdit(real_idx);
                    if e_hov || is_editing_this {
                        fill_rrect(
                            dst,
                            cw,
                            ch,
                            re[0],
                            re[1],
                            re[2],
                            re[3],
                            6.0,
                            if is_editing_this {
                                [48, 209, 88, 86]
                            } else {
                                [10, 132, 255, 86]
                            },
                        );
                    }
                    let ecx = re[0] + re[2] * 0.5;
                    let ecy = re[1] + re[3] * 0.5;
                    let ecol = if is_editing_this {
                        [165, 250, 190, 255]
                    } else if e_hov {
                        [224, 240, 255, 255]
                    } else {
                        [186, 196, 214, 150]
                    };
                    // Crisp diagonal pencil stroke + nib
                    draw_segment(dst, cw, ch, ecx - 3.2, ecy + 3.2, ecx + 2.6, ecy - 2.6, 0.85, ecol);
                    draw_segment(dst, cw, ch, ecx + 1.4, ecy - 3.4, ecx + 3.4, ecy - 1.4, 0.75, ecol);
                    draw_segment(dst, cw, ch, ecx - 3.6, ecy + 3.6, ecx - 1.8, ecy + 3.2, 0.75, ecol);

                    // Delete `x` button on right
                    let rd = cal_rem_del_rect(vi, has_scroll);
                    let d_hov = hover == CalendarHit::ReminderDelete(real_idx);
                    if d_hov {
                        fill_rrect(dst, cw, ch, rd[0], rd[1], rd[2], rd[3], 6.0, [255, 69, 58, 96]);
                    }
                    let dcx = rd[0] + rd[2] * 0.5;
                    let dcy = rd[1] + rd[3] * 0.5;
                    let xcol = if d_hov {
                        [255, 220, 218, 255]
                    } else {
                        [186, 196, 214, 155]
                    };
                    draw_segment(dst, cw, ch, dcx - 3.0, dcy - 3.0, dcx + 3.0, dcy + 3.0, 0.8, xcol);
                    draw_segment(dst, cw, ch, dcx + 3.0, dcy - 3.0, dcx - 3.0, dcy + 3.0, 0.8, xcol);
                }

                // Sleek right-edge scrollbar track + proportional thumb when > 3 notes
                if has_scroll {
                    let track_x = 318.0f32;
                    let track_y = 351.0f32;
                    let track_h = 68.0f32;
                    fill_rrect(dst, cw, ch, track_x, track_y, 4.0, track_h, 2.0, [255, 255, 255, 18]);
                    let thumb_h = ((3.0 / rems.len() as f32) * track_h).clamp(16.0, track_h);
                    let frac = if max_scroll > 0 {
                        scroll as f32 / max_scroll as f32
                    } else {
                        0.0
                    };
                    let thumb_y = track_y + frac * (track_h - thumb_h);
                    fill_rrect(dst, cw, ch, track_x, thumb_y, 4.0, thumb_h, 2.0, [172, 198, 236, 175]);
                }
            }

            // Always-visible Add/Edit Reminder bar + Clock Time Picker button + `>`/`✓` Send button (`y = 424..448`)
            let nb = cal_add_box_rect();
            let editing_existing = editing_note_id.is_some();
            let nb_bg = if note_editing {
                if editing_existing {
                    [48, 209, 88, 38]
                } else {
                    [10, 132, 255, 42]
                }
            } else if hover == CalendarHit::NoteBox {
                [255, 255, 255, 24]
            } else {
                [255, 255, 255, 11]
            };
            fill_rrect(dst, cw, ch, nb[0], nb[1], nb[2], nb[3], 7.0, nb_bg);
            if note_editing {
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    nb[0] + 6.0,
                    nb[1] + nb[3] - 1.5,
                    nb[2] - 12.0,
                    1.5,
                    0.75,
                    if editing_existing {
                        [58, 222, 108, 235]
                    } else {
                        [48, 168, 255, 235]
                    },
                );
                let max_in_w = nb[2] as i32 - 16;
                let full_disp = if note_select_all {
                    note_draft.to_string()
                } else {
                    format!("{note_draft}|")
                };
                // Slide tail into view when typing long text so the caret `|` is always visible!
                let mut visible_disp = full_disp.as_str();
                if text.measure(text.font_reg_11, visible_disp).0 > max_in_w {
                    for (byte_i, _) in full_disp.char_indices() {
                        let tail = &full_disp[byte_i..];
                        if text.measure(text.font_reg_11, tail).0 <= max_in_w {
                            visible_disp = tail;
                            break;
                        }
                    }
                }
                if note_select_all && !visible_disp.is_empty() {
                    let sel_w = (text.measure(text.font_reg_11, visible_disp).0 as f32 + 4.0)
                        .min(nb[2] - 12.0);
                    fill_rrect(
                        dst,
                        cw,
                        ch,
                        nb[0] + 6.0,
                        nb[1] + 3.0,
                        sel_w,
                        nb[3] - 7.0,
                        4.0,
                        [10, 132, 255, 135],
                    );
                }
                text.draw_clipped(
                    dst,
                    cw,
                    ch,
                    text.font_reg_11,
                    visible_disp,
                    nb[0] as i32 + 8,
                    nb[1] as i32 + 4,
                    max_in_w,
                    [248, 250, 255, 255],
                );
            } else {
                text.draw_clipped(
                    dst,
                    cw,
                    ch,
                    text.font_reg_11,
                    "+ Add reminder...",
                    nb[0] as i32 + 8,
                    nb[1] as i32 + 4,
                    nb[2] as i32 - 14,
                    [168, 178, 198, 165],
                );
            }

            // Clock Icon / Chosen Time button (`x = 230..290`, fits full "12:48 PM" cleanly!)
            let tc = cal_time_chip_rect();
            let tc_hov = hover == CalendarHit::ReminderTimeChip;
            let tc_active = picked_time.is_some() || time_picker_open;
            let tc_bg = if tc_active {
                if tc_hov {
                    [30, 148, 255, 235]
                } else {
                    [10, 132, 255, 185]
                }
            } else if tc_hov {
                [255, 255, 255, 32]
            } else {
                [255, 255, 255, 15]
            };
            fill_rrect(dst, cw, ch, tc[0], tc[1], tc[2], tc[3], 7.0, tc_bg);
            if let Some(hm) = picked_time {
                let lbl = format_hm(hm, clock_fmt.use_24h);
                text.draw_centered(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    &lbl,
                    tc[0] + tc[2] * 0.5,
                    tc[1] as i32 + 5,
                    [255, 255, 255, 255],
                );
            } else {
                // Crisp vector Clock icon (ring + 12-to-3 hands)
                let ccx = tc[0] + tc[2] * 0.5;
                let ccy = tc[1] + tc[3] * 0.5;
                let ccol = if tc_active || tc_hov {
                    [248, 251, 255, 245]
                } else {
                    [196, 208, 228, 215]
                };
                draw_arc(dst, cw, ch, ccx, ccy, 5.2, 0.72, 0.0, 2.0 * PI, ccol);
                draw_segment(dst, cw, ch, ccx, ccy, ccx, ccy - 3.0, 0.72, ccol);
                draw_segment(dst, cw, ch, ccx, ccy, ccx + 2.4, ccy + 1.0, 0.72, ccol);
            }

            // Small `>` Send button (or green `✓` Save when editing an existing note, `x = 294..322`)
            let sb = cal_note_send_rect();
            let sb_hov = hover == CalendarHit::NoteSend;
            let has_draft = !note_draft.trim().is_empty();
            let sb_bg = if has_draft {
                if editing_existing {
                    if sb_hov { [58, 222, 108, 245] } else { [42, 188, 86, 215] }
                } else if sb_hov {
                    [38, 158, 255, 245]
                } else {
                    [10, 132, 255, 205]
                }
            } else if sb_hov {
                [255, 255, 255, 30]
            } else {
                [255, 255, 255, 14]
            };
            fill_rrect(dst, cw, ch, sb[0], sb[1], sb[2], sb[3], 7.0, sb_bg);
            let scx = sb[0] + sb[2] * 0.5;
            let scy = sb[1] + sb[3] * 0.5;
            let scol = if has_draft {
                [255, 255, 255, 255]
            } else if sb_hov {
                [235, 242, 252, 225]
            } else {
                [186, 198, 218, 175]
            };
            if editing_existing {
                draw_segment(dst, cw, ch, scx - 3.4, scy + 0.2, scx - 0.8, scy + 3.0, 0.95, scol);
                draw_segment(dst, cw, ch, scx - 0.8, scy + 3.0, scx + 3.8, scy - 2.8, 0.95, scol);
            } else {
                draw_segment(dst, cw, ch, scx - 2.0, scy - 3.8, scx + 2.4, scy, 0.9, scol);
                draw_segment(dst, cw, ch, scx + 2.4, scy, scx - 2.0, scy + 3.8, 0.9, scol);
            }

            // 7. Compact Custom-Time Focus Strip (`y = 464..524`, height 60 — down from 102!)
            fill_rrect(dst, cw, ch, 24.0, 464.0, 308.0, 60.0, 14.0, [255, 255, 255, 16]);
            fill_rrect(dst, cw, ch, 34.0, 464.0, 288.0, 1.0, 0.5, [255, 255, 255, 38]);

            let focus_hdr = if focus.finished_ticks > 0 {
                "Focus Complete!"
            } else if focus.running {
                "Focus Running"
            } else {
                "Focus"
            };
            text.draw(
                dst,
                cw,
                ch,
                text.font_semi_12,
                focus_hdr,
                35,
                470,
                if focus.finished_ticks > 0 {
                    [72, 232, 128, 255]
                } else if focus.running {
                    [110, 206, 255, 255]
                } else {
                    [240, 243, 250, 245]
                },
            );

            // Auto-DND mini toggle pill
            let r_ad = cal_focus_autodnd_rect();
            let ad_bg = if focus_auto_dnd {
                if hover == CalendarHit::FocusAutoDnd {
                    [146, 98, 255, 130]
                } else {
                    [130, 82, 245, 86]
                }
            } else if hover == CalendarHit::FocusAutoDnd {
                [255, 255, 255, 34]
            } else {
                [255, 255, 255, 14]
            };
            fill_rrect(dst, cw, ch, r_ad[0], r_ad[1], r_ad[2], r_ad[3], 9.0, ad_bg);
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_small_10,
                if focus_auto_dnd { "DND" } else { "DND Off" },
                r_ad[0] + r_ad[2] * 0.5,
                r_ad[1] as i32 + 2,
                if focus_auto_dnd {
                    [236, 224, 255, 255]
                } else {
                    [184, 192, 208, 190]
                },
            );

            // Custom `-` / Countdown / `+` + Start/Pause + Reset on a single sleek control row
            let r_minus = cal_focus_minus_rect();
            fill_rrect(
                dst,
                cw,
                ch,
                r_minus[0],
                r_minus[1],
                r_minus[2],
                r_minus[3],
                7.0,
                if hover == CalendarHit::FocusMinus {
                    [255, 255, 255, 36]
                } else {
                    [255, 255, 255, 16]
                },
            );
            let mcx = r_minus[0] + r_minus[2] * 0.5;
            let mcy = r_minus[1] + r_minus[3] * 0.5;
            draw_segment(dst, cw, ch, mcx - 4.0, mcy, mcx + 4.0, mcy, 0.9, [236, 242, 252, 235]);

            let mmss = focus.format_mmss();
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_stat_18,
                &mmss,
                92.0,
                490,
                if focus.finished_ticks > 0 {
                    [72, 232, 128, 255]
                } else {
                    [248, 250, 255, 255]
                },
            );

            let r_plus = cal_focus_plus_rect();
            fill_rrect(
                dst,
                cw,
                ch,
                r_plus[0],
                r_plus[1],
                r_plus[2],
                r_plus[3],
                7.0,
                if hover == CalendarHit::FocusPlus {
                    [255, 255, 255, 36]
                } else {
                    [255, 255, 255, 16]
                },
            );
            let plcx = r_plus[0] + r_plus[2] * 0.5;
            let plcy = r_plus[1] + r_plus[3] * 0.5;
            draw_segment(dst, cw, ch, plcx - 4.0, plcy, plcx + 4.0, plcy, 0.9, [236, 242, 252, 235]);
            draw_segment(dst, cw, ch, plcx, plcy - 4.0, plcx, plcy + 4.0, 0.9, [236, 242, 252, 235]);

            let r_start = cal_focus_start_rect();
            let start_bg = if focus.running {
                if hover == CalendarHit::FocusStartPause {
                    [255, 179, 64, 210]
                } else {
                    [255, 159, 40, 165]
                }
            } else if hover == CalendarHit::FocusStartPause {
                [30, 148, 255, 250]
            } else {
                [10, 132, 255, 220]
            };
            fill_rrect(dst, cw, ch, r_start[0], r_start[1], r_start[2], r_start[3], 8.0, start_bg);
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_reg_11,
                if focus.running {
                    "Pause"
                } else if focus.remaining_secs > 0 && focus.remaining_secs < focus.duration_mins * 60 {
                    "Resume"
                } else {
                    "Start"
                },
                r_start[0] + r_start[2] * 0.5,
                r_start[1] as i32 + 3,
                [255, 255, 255, 255],
            );

            let r_rst = cal_focus_reset_rect();
            fill_rrect(
                dst,
                cw,
                ch,
                r_rst[0],
                r_rst[1],
                r_rst[2],
                r_rst[3],
                8.0,
                if hover == CalendarHit::FocusReset {
                    [255, 255, 255, 36]
                } else {
                    [255, 255, 255, 18]
                },
            );
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_reg_11,
                "Reset",
                r_rst[0] + r_rst[2] * 0.5,
                r_rst[1] as i32 + 3,
                [224, 230, 242, 235],
            );

            // Slim progress bar along the bottom edge of Focus strip
            let bar_x = 34.0f32;
            let bar_y = 518.0f32;
            let bar_w = 288.0f32;
            fill_rrect(dst, cw, ch, bar_x, bar_y, bar_w, 3.0, 1.5, [255, 255, 255, 22]);
            let prog = focus.progress_01();
            if prog > 0.002 {
                let fill_col = if focus.finished_ticks > 0 {
                    [52, 211, 108, 255]
                } else if focus.running {
                    [48, 176, 255, 255]
                } else {
                    [255, 179, 64, 235]
                };
                fill_rrect(dst, cw, ch, bar_x, bar_y, (bar_w * prog).max(3.0), 3.0, 1.5, fill_col);
            }

            // 8. Symbol-only Quick Tools Strip below Focus (`y = 532..562`: Calculator, Color Picker, Quick Snip)
            let tool_items = [
                (0usize, CalendarHit::ToolCalc),
                (1usize, CalendarHit::ToolColorPicker),
                (2usize, CalendarHit::ToolQuickSnip),
            ];
            for (idx, hit_id) in tool_items {
                let tr = cal_tool_rect(idx);
                let thov = hover == hit_id;
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    tr[0],
                    tr[1],
                    tr[2],
                    tr[3],
                    9.0,
                    if thov { [255, 255, 255, 34] } else { [255, 255, 255, 14] },
                );
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    tr[0] + 8.0,
                    tr[1],
                    tr[2] - 16.0,
                    1.0,
                    0.5,
                    [255, 255, 255, if thov { 54 } else { 24 }],
                );
                let tcx = tr[0] + tr[2] * 0.5;
                let tcy = tr[1] + tr[3] * 0.5;
                let col = if thov { [250, 252, 255, 255] } else { [214, 224, 242, 225] };
                match idx {
                    0 => {
                        // Crisp compact vector Calculator symbol
                        stroke_rrect(dst, cw, ch, tcx - 4.8, tcy - 6.0, 9.6, 12.0, 2.0, 0.85, col);
                        fill_rrect(dst, cw, ch, tcx - 2.8, tcy - 4.2, 5.6, 2.2, 0.6, [92, 198, 255, 235]);
                        fill_rrect(dst, cw, ch, tcx - 2.7, tcy - 0.4, 1.8, 1.7, 0.5, col);
                        fill_rrect(dst, cw, ch, tcx + 0.9, tcy - 0.4, 1.8, 1.7, 0.5, col);
                        fill_rrect(dst, cw, ch, tcx - 2.7, tcy + 2.4, 1.8, 1.7, 0.5, col);
                        fill_rrect(dst, cw, ch, tcx + 0.9, tcy + 2.4, 1.8, 1.7, 0.5, [92, 198, 255, 235]);
                    }
                    1 => {
                        // Crisp compact vector Eyedropper / Pipette symbol
                        draw_segment(dst, cw, ch, tcx - 4.4, tcy + 4.4, tcx + 1.2, tcy - 1.2, 1.05, col);
                        draw_segment(dst, cw, ch, tcx - 5.0, tcy + 5.0, tcx - 3.0, tcy + 3.0, 0.7, [255, 190, 82, 245]);
                        draw_segment(dst, cw, ch, tcx - 0.3, tcy - 2.7, tcx + 2.7, tcy + 0.3, 1.0, col);
                        draw_segment(dst, cw, ch, tcx + 1.2, tcy - 1.2, tcx + 4.1, tcy - 4.1, 1.7, [132, 212, 255, 245]);
                    }
                    _ => {
                        // Crisp compact vector Quick Snip / Region Crop symbol
                        draw_segment(dst, cw, ch, tcx - 5.2, tcy - 4.4, tcx - 1.9, tcy - 4.4, 0.88, col);
                        draw_segment(dst, cw, ch, tcx - 5.2, tcy - 4.4, tcx - 5.2, tcy - 1.2, 0.88, col);
                        draw_segment(dst, cw, ch, tcx + 1.9, tcy - 4.4, tcx + 5.2, tcy - 4.4, 0.88, col);
                        draw_segment(dst, cw, ch, tcx + 5.2, tcy - 4.4, tcx + 5.2, tcy - 1.2, 0.88, col);
                        draw_segment(dst, cw, ch, tcx - 5.2, tcy + 4.4, tcx - 1.9, tcy + 4.4, 0.88, col);
                        draw_segment(dst, cw, ch, tcx - 5.2, tcy + 1.2, tcx - 5.2, tcy + 4.4, 0.88, col);
                        draw_segment(dst, cw, ch, tcx + 1.9, tcy + 4.4, tcx + 5.2, tcy + 4.4, 0.88, col);
                        draw_segment(dst, cw, ch, tcx + 5.2, tcy + 1.2, tcx + 5.2, tcy + 4.4, 0.88, col);
                        draw_segment(dst, cw, ch, tcx - 1.9, tcy, tcx + 1.9, tcy, 0.8, [92, 198, 255, 235]);
                        draw_segment(dst, cw, ch, tcx, tcy - 1.9, tcx, tcy + 1.9, 0.8, [92, 198, 255, 235]);
                    }
                }
            }

            // Context hover hint in dedicated bottom breathing space
            let hint = match hover {
                CalendarHit::DndToggle => {
                    if sys.dnd_on {
                        Some("Do Not Disturb: ON · Right-click for Settings")
                    } else {
                        Some("Do Not Disturb: OFF · Right-click for Settings")
                    }
                }
                CalendarHit::NotificationsBtn => {
                    Some("Open Windows Notifications (Win+N) · Right-click: Settings")
                }
                CalendarHit::FormatBtn => Some("Clock Format & Reminder Alert Settings"),
                CalendarHit::ReminderTimeChip => {
                    Some("Quick alarm offset · or type \"14:30 Task\" / \"2:30pm Task\"")
                }
                CalendarHit::FocusMinus | CalendarHit::FocusPlus => {
                    Some("Click ±5m · Scroll wheel over Focus for ±1m (1–180m)")
                }
                CalendarHit::ToolCalc => Some("Calculator & Unit Converter (type math or units)"),
                CalendarHit::ToolColorPicker => Some("Screen Color Picker · Click any pixel to copy #HEX"),
                CalendarHit::ToolQuickSnip => Some("Quick Region Screenshot (Snipping Tool)"),
                _ => None,
            };
            if let Some(h) = hint {
                text.draw_centered(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    h,
                    cw as f32 * 0.5,
                    562,
                    [174, 192, 222, 220],
                );
            }
        }

        CalendarPage::Calc => {
            // 1. Header (`← Calculator & Units`)
            let rb = cal_fmt_back_rect();
            if hover == CalendarHit::CalcBack {
                fill_rrect(dst, cw, ch, rb[0], rb[1], rb[2], rb[3], 9.0, [255, 255, 255, 32]);
            }
            draw_back_arrow_icon(
                dst,
                cw,
                ch,
                rb[0] + rb[2] * 0.5,
                rb[1] + rb[3] * 0.5,
                [242, 246, 252, 255],
            );
            text.draw(
                dst,
                cw,
                ch,
                text.font_bold_13,
                "Calculator & Units",
                60,
                28,
                [248, 249, 252, 255],
            );
            fill_rrect(dst, cw, ch, 24.0, 55.0, 308.0, 1.0, 0.5, [255, 255, 255, 24]);

            // 2. Frosted Expression & Live-Evaluated Result Display (`y = 66..164`)
            let dr = cal_calc_display_rect();
            fill_rrect(dst, cw, ch, dr[0], dr[1], dr[2], dr[3], 14.0, [255, 255, 255, 16]);
            fill_rrect(dst, cw, ch, dr[0] + 10.0, dr[1], dr[2] - 20.0, 1.0, 0.5, [255, 255, 255, 38]);
            if calc_expr.is_empty() {
                text.draw(
                    dst,
                    cw,
                    ch,
                    text.font_reg_11,
                    "Type math or \"16gb to mb\"...",
                    36,
                    80,
                    [168, 182, 206, 170],
                );
            } else {
                let expr_disp = format!("{calc_expr}|");
                text.draw_clipped(
                    dst,
                    cw,
                    ch,
                    text.font_semi_12,
                    &expr_disp,
                    36,
                    79,
                    284,
                    [214, 224, 242, 230],
                );
            }
            let res_line = if calc_copied {
                "Copied to clipboard!".to_string()
            } else if let Some(val) = calc_result {
                format!("= {val}")
            } else if calc_expr.is_empty() {
                "0".to_string()
            } else {
                "...".to_string()
            };
            let res_col = if calc_copied {
                [72, 232, 128, 255]
            } else if calc_result.is_some() {
                [248, 251, 255, 255]
            } else {
                [172, 184, 206, 175]
            };
            let (rw, _) = text.measure(text.font_hero_26, &res_line);
            text.draw_clipped(
                dst,
                cw,
                ch,
                text.font_hero_26,
                &res_line,
                (320 - rw).max(36),
                114,
                284,
                res_col,
            );

            // Subtle unit-converter hint line
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_small_10,
                "Supports + − × ÷ % ^ ( ) · 16gb to mb · 180cm to ft · 100f to c",
                cw as f32 * 0.5,
                172,
                [162, 176, 202, 185],
            );

            // 3. 4x5 Liquid-Glass Tactile Keypad (`y = 194..518`)
            const KEYS: [&str; 20] = [
                "C", "⌫", "( )", "÷",
                "7", "8", "9", "×",
                "4", "5", "6", "−",
                "1", "2", "3", "+",
                "0", ".", "%", "=",
            ];
            for (idx, lbl) in KEYS.iter().enumerate() {
                let kr = cal_calc_key_rect(idx);
                let hov = hover == CalendarHit::CalcKey(idx);
                let is_eq = idx == 19;
                let is_op = matches!(idx, 3 | 7 | 11 | 15);
                let is_top = idx < 3;
                let bg = if is_eq {
                    if hov { [34, 152, 255, 250] } else { [10, 132, 255, 222] }
                } else if is_op {
                    if hov { [10, 132, 255, 96] } else { [10, 132, 255, 52] }
                } else if is_top {
                    if hov { [255, 255, 255, 42] } else { [255, 255, 255, 24] }
                } else if hov {
                    [255, 255, 255, 34]
                } else {
                    [255, 255, 255, 16]
                };
                fill_rrect(dst, cw, ch, kr[0], kr[1], kr[2], kr[3], 12.0, bg);
                let fg = if is_eq {
                    [255, 255, 255, 255]
                } else if is_op {
                    [146, 214, 255, 255]
                } else if idx == 0 {
                    [255, 168, 156, 245]
                } else {
                    [244, 247, 254, 248]
                };
                text.draw_centered(
                    dst,
                    cw,
                    ch,
                    text.font_stat_18,
                    lbl,
                    kr[0] + kr[2] * 0.5,
                    kr[1] as i32 + 16,
                    fg,
                );
            }

            // 4. Bottom Copy Result CTA (`y = 526..560`)
            let cr = cal_calc_copy_rect();
            let c_hov = hover == CalendarHit::CalcCopyResult;
            let has_res = calc_result.is_some();
            fill_rrect(
                dst,
                cw,
                ch,
                cr[0],
                cr[1],
                cr[2],
                cr[3],
                10.0,
                if calc_copied {
                    [46, 198, 112, 195]
                } else if has_res {
                    if c_hov { [255, 255, 255, 38] } else { [255, 255, 255, 20] }
                } else {
                    [255, 255, 255, 11]
                },
            );
            let copy_lbl = if calc_copied {
                "Copied Result!".to_string()
            } else if let Some(val) = calc_result {
                format!("Copy Result ({val})")
            } else {
                "Copy Result".to_string()
            };
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_reg_11,
                &copy_lbl,
                cr[0] + cr[2] * 0.5,
                cr[1] as i32 + 9,
                if has_res || calc_copied {
                    [246, 250, 255, 245]
                } else {
                    [172, 184, 204, 150]
                },
            );
        }

        CalendarPage::Format => {
            // 1. Sub-page Header (`← Clock & Reminders`)
            let rb = cal_fmt_back_rect();
            if hover == CalendarHit::FormatBack {
                fill_rrect(dst, cw, ch, rb[0], rb[1], rb[2], rb[3], 9.0, [255, 255, 255, 32]);
            }
            draw_back_arrow_icon(
                dst,
                cw,
                ch,
                rb[0] + rb[2] * 0.5,
                rb[1] + rb[3] * 0.5,
                [242, 246, 252, 255],
            );
            text.draw(
                dst,
                cw,
                ch,
                text.font_bold_13,
                "Clock & Reminders",
                60,
                28,
                [248, 249, 252, 255],
            );
            fill_rrect(dst, cw, ch, 24.0, 55.0, 308.0, 1.0, 0.5, [255, 255, 255, 24]);

            // 2. Compact Live Dock Clock Preview Capsule (`y = 63..109`)
            fill_rrect(dst, cw, ch, 24.0, 63.0, 308.0, 46.0, 13.0, [255, 255, 255, 14]);
            fill_rrect(dst, cw, ch, 34.0, 63.0, 288.0, 1.0, 0.5, [255, 255, 255, 36]);
            let prev_w = clock_w_for_format(clock_fmt) + 20.0;
            let prev_x = (cw as f32 - prev_w) * 0.5;
            fill_rrect(dst, cw, ch, prev_x, 68.0, prev_w, 36.0, 11.0, [255, 255, 255, 22]);
            fill_rrect(
                dst,
                cw,
                ch,
                prev_x + 10.0,
                68.0,
                prev_w - 20.0,
                1.0,
                0.5,
                [255, 255, 255, 48],
            );
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_semi_12,
                &sys.time_str,
                cw as f32 * 0.5,
                71,
                [248, 250, 255, 255],
            );
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_small_10,
                &sys.date_str,
                cw as f32 * 0.5,
                87,
                [225, 232, 245, 190],
            );

            // 3. Compact 2x2 Clock Format Toggles (`y = 117..187`)
            let toggles = [
                ("24-Hour", clock_fmt.use_24h, CalendarHit::Toggle24h),
                ("Seconds", clock_fmt.show_seconds, CalendarHit::ToggleSeconds),
                ("Weekday", clock_fmt.show_day, CalendarHit::ToggleDay),
                ("Year", clock_fmt.show_year, CalendarHit::ToggleYear),
            ];
            for (i, (label, on, hit_id)) in toggles.iter().enumerate() {
                let rr = cal_fmt_toggle_rect(i);
                let hov = hover == *hit_id;
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    rr[0],
                    rr[1],
                    rr[2],
                    rr[3],
                    10.0,
                    if hov {
                        [255, 255, 255, 26]
                    } else {
                        [255, 255, 255, 14]
                    },
                );
                text.draw(
                    dst,
                    cw,
                    ch,
                    text.font_reg_11,
                    label,
                    rr[0] as i32 + 11,
                    rr[1] as i32 + 8,
                    [240, 244, 252, 245],
                );
                let sw_r = [rr[0] + rr[2] - 42.0, rr[1] + 7.0, 32.0, 18.0];
                draw_toggle_switch(dst, cw, ch, sw_r, *on, hov);
            }

            // 4. Date Style Selector Pills (`y = 195..267`)
            text.draw(
                dst,
                cw,
                ch,
                text.font_small_10,
                "Date Style",
                26,
                196,
                [184, 196, 218, 215],
            );
            let styles: [(u8, &str); 5] = [
                (0, "Dec 14"),
                (1, "14 Dec"),
                (2, "14/12"),
                (3, "12/14"),
                (4, "ISO (2026-12-14)"),
            ];
            for (idx, lbl) in styles {
                let sr = cal_fmt_style_rect(idx);
                let active = clock_fmt.date_fmt == idx;
                let hov = hover == CalendarHit::DateFmt(idx);
                let bg = if active {
                    if hov {
                        [30, 148, 255, 245]
                    } else {
                        [10, 132, 255, 210]
                    }
                } else if hov {
                    [255, 255, 255, 32]
                } else {
                    [255, 255, 255, 15]
                };
                fill_rrect(dst, cw, ch, sr[0], sr[1], sr[2], sr[3], 9.0, bg);
                text.draw_centered(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    lbl,
                    sr[0] + sr[2] * 0.5,
                    sr[1] as i32 + 5,
                    if active {
                        [255, 255, 255, 255]
                    } else {
                        [218, 224, 238, 225]
                    },
                );
            }

            // 5. Reminder Alerts Settings Section (`y = 277..480`)
            fill_rrect(dst, cw, ch, 24.0, 277.0, 308.0, 1.0, 0.5, [255, 255, 255, 22]);
            text.draw(
                dst,
                cw,
                ch,
                text.font_semi_12,
                "Reminder Alerts",
                26,
                285,
                [242, 246, 254, 245],
            );

            let rem_toggles = [
                ("Popup Alerts", rem_popups, CalendarHit::ToggleRemPopups, cal_fmt_rem_popups_rect()),
                ("Alert Chime", rem_chime, CalendarHit::ToggleRemChime, cal_fmt_rem_chime_rect()),
            ];
            for (label, on, hit_id, rr) in rem_toggles {
                let hov = hover == hit_id;
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    rr[0],
                    rr[1],
                    rr[2],
                    rr[3],
                    10.0,
                    if hov {
                        [255, 255, 255, 26]
                    } else {
                        [255, 255, 255, 14]
                    },
                );
                text.draw(
                    dst,
                    cw,
                    ch,
                    text.font_reg_11,
                    label,
                    rr[0] as i32 + 12,
                    rr[1] as i32 + 9,
                    [240, 244, 252, 245],
                );
                let sw_r = [rr[0] + rr[2] - 46.0, rr[1] + 7.0, 36.0, 20.0];
                draw_toggle_switch(dst, cw, ch, sw_r, on, hov);
            }

            // Popup Position Pills
            text.draw(
                dst,
                cw,
                ch,
                text.font_small_10,
                "Popup Position",
                26,
                389,
                [184, 196, 218, 215],
            );
            for (idx, lbl) in [(0u8, "Top Center"), (1, "Bottom Right"), (2, "Above Dock")] {
                let pr = cal_fmt_rem_pos_rect(idx);
                let active = rem_pos == idx;
                let hov = hover == CalendarHit::RemPos(idx);
                let bg = if active {
                    if hov { [30, 148, 255, 245] } else { [10, 132, 255, 210] }
                } else if hov {
                    [255, 255, 255, 32]
                } else {
                    [255, 255, 255, 15]
                };
                fill_rrect(dst, cw, ch, pr[0], pr[1], pr[2], pr[3], 9.0, bg);
                text.draw_centered(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    lbl,
                    pr[0] + pr[2] * 0.5,
                    pr[1] as i32 + 5,
                    if active { [255, 255, 255, 255] } else { [218, 224, 238, 225] },
                );
            }

            // Snooze Duration Pills
            text.draw(
                dst,
                cw,
                ch,
                text.font_small_10,
                "Snooze Duration",
                26,
                437,
                [184, 196, 218, 215],
            );
            for (i, (mins, lbl)) in [(5u8, "5 min"), (10, "10 min"), (15, "15 min")]
                .iter()
                .enumerate()
            {
                let sr = cal_fmt_rem_snooze_rect(i);
                let active = rem_snooze == *mins;
                let hov = hover == CalendarHit::RemSnooze(*mins);
                let bg = if active {
                    if hov { [30, 148, 255, 245] } else { [10, 132, 255, 210] }
                } else if hov {
                    [255, 255, 255, 32]
                } else {
                    [255, 255, 255, 15]
                };
                fill_rrect(dst, cw, ch, sr[0], sr[1], sr[2], sr[3], 9.0, bg);
                text.draw_centered(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    lbl,
                    sr[0] + sr[2] * 0.5,
                    sr[1] as i32 + 5,
                    if active { [255, 255, 255, 255] } else { [218, 224, 238, 225] },
                );
            }

            // 6. Footer Windows Settings Shortcuts (`y = 489..531`)
            fill_rrect(dst, cw, ch, 24.0, 489.0, 308.0, 1.0, 0.5, [255, 255, 255, 22]);
            let r_dt = cal_fmt_dt_settings_rect();
            fill_rrect(
                dst,
                cw,
                ch,
                r_dt[0],
                r_dt[1],
                r_dt[2],
                r_dt[3],
                10.0,
                if hover == CalendarHit::OpenDateTimeSettings {
                    [255, 255, 255, 34]
                } else {
                    [255, 255, 255, 16]
                },
            );
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_reg_11,
                "Date & Time Settings",
                r_dt[0] + r_dt[2] * 0.5,
                r_dt[1] as i32 + 8,
                [232, 238, 248, 235],
            );

            let r_ns = cal_fmt_notif_settings_rect();
            fill_rrect(
                dst,
                cw,
                ch,
                r_ns[0],
                r_ns[1],
                r_ns[2],
                r_ns[3],
                10.0,
                if hover == CalendarHit::OpenNotifSettings {
                    [255, 255, 255, 34]
                } else {
                    [255, 255, 255, 16]
                },
            );
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_reg_11,
                "Notification Settings",
                r_ns[0] + r_ns[2] * 0.5,
                r_ns[1] as i32 + 8,
                [232, 238, 248, 235],
            );
        }
    }
}

// ============================================================================
// Dynamic-Island-Style Floating OSD Alert Pill (Volume, Brightness, Charging, Caps, DND)
// ============================================================================

pub const OSD_W: i32 = 236;
pub const OSD_H: i32 = 58;
const OSD_PAD: i32 = 10;

pub unsafe fn render_osd_popup(dst: &mut [u8], kind: &OsdKind, text: &TextPainter) {
    let cw = OSD_W;
    let ch = OSD_H;
    let px = OSD_PAD as f32;
    let py = OSD_PAD as f32;
    let pw = (cw - OSD_PAD * 2) as f32;
    let ph = (ch - OSD_PAD * 2) as f32;

    // Cached obsidian Liquid-Glass pill (< 55 KB while active, freed on hide -> 0 B idle, <0.08ms rapid redraw!)
    blit_cached_liquid_glass_panel(&OSD_GLASS_CACHE, dst, cw, ch, px, py, pw, ph, ph * 0.5, 0.93);

    let icx = px + 22.0;
    let icy = py + ph * 0.5;
    let bar_x = px + 44.0;
    let bar_w = pw - 96.0;

    match *kind {
        OsdKind::Volume { pct, muted } => {
            if muted {
                draw_speaker_icon(dst, cw, ch, icx - 7.5, icy, true, [242, 244, 250, 235]);
            } else {
                draw_speaker_icon(dst, cw, ch, icx - 7.5, icy, false, [242, 246, 255, 245]);
                if pct > 0 {
                    draw_arc(dst, cw, ch, icx + 0.6, icy, 3.2, 0.72, -0.78, 0.78, [120, 206, 255, 240]);
                }
                if pct >= 50 {
                    draw_arc(dst, cw, ch, icx + 0.6, icy, 5.6, 0.72, -0.78, 0.78, [120, 206, 255, 200]);
                }
            }
            fill_rrect(dst, cw, ch, bar_x, icy - 3.0, bar_w, 6.0, 3.0, [255, 255, 255, 32]);
            let fill_pct = if muted { 0 } else { pct.min(100) };
            if fill_pct > 0 {
                let fw = ((fill_pct as f32 / 100.0) * bar_w).max(6.0);
                fill_rrect(dst, cw, ch, bar_x, icy - 3.0, fw, 6.0, 3.0, [48, 176, 255, 255]);
            }
            let lbl = if muted { "Mute".to_string() } else { format!("{pct}%") };
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_semi_12,
                &lbl,
                px + pw - 26.0,
                icy as i32 - 8,
                if muted { [255, 118, 108, 255] } else { [245, 248, 255, 245] },
            );
        }
        OsdKind::Brightness { pct } => {
            draw_sun_icon(dst, cw, ch, icx, icy, [255, 214, 102, 255]);
            fill_rrect(dst, cw, ch, bar_x, icy - 3.0, bar_w, 6.0, 3.0, [255, 255, 255, 32]);
            let fw = ((pct.min(100) as f32 / 100.0) * bar_w).max(6.0);
            fill_rrect(dst, cw, ch, bar_x, icy - 3.0, fw, 6.0, 3.0, [255, 204, 72, 255]);
            let lbl = format!("{pct}%");
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_semi_12,
                &lbl,
                px + pw - 26.0,
                icy as i32 - 8,
                [248, 246, 238, 245],
            );
        }
        OsdKind::Charging { plugged, pct } => {
            let col = if plugged {
                [52, 224, 118, 255]
            } else {
                [255, 186, 74, 255]
            };
            draw_bolt_icon(dst, cw, ch, icx, icy, col);
            let title = if plugged {
                format!("Charging · {pct}%")
            } else {
                format!("On Battery · {pct}%")
            };
            text.draw(
                dst,
                cw,
                ch,
                text.font_semi_12,
                &title,
                bar_x as i32,
                icy as i32 - 8,
                [245, 248, 255, 250],
            );
        }
        OsdKind::CapsLock { on } => {
            fill_rrect(
                dst,
                cw,
                ch,
                icx - 9.0,
                icy - 9.0,
                18.0,
                18.0,
                6.0,
                if on { [10, 132, 255, 225] } else { [255, 255, 255, 26] },
            );
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_semi_12,
                "A",
                icx,
                icy as i32 - 8,
                [255, 255, 255, 255],
            );
            text.draw(
                dst,
                cw,
                ch,
                text.font_semi_12,
                if on { "Caps Lock ON" } else { "Caps Lock OFF" },
                bar_x as i32,
                icy as i32 - 8,
                if on { [146, 214, 255, 255] } else { [214, 220, 234, 225] },
            );
        }
        OsdKind::NumLock { on } => {
            fill_rrect(
                dst,
                cw,
                ch,
                icx - 9.0,
                icy - 9.0,
                18.0,
                18.0,
                6.0,
                if on { [32, 188, 168, 225] } else { [255, 255, 255, 26] },
            );
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_semi_12,
                "#",
                icx,
                icy as i32 - 8,
                [255, 255, 255, 255],
            );
            text.draw(
                dst,
                cw,
                ch,
                text.font_semi_12,
                if on { "Num Lock ON" } else { "Num Lock OFF" },
                bar_x as i32,
                icy as i32 - 8,
                if on { [134, 240, 222, 255] } else { [214, 220, 234, 225] },
            );
        }
        OsdKind::Dnd { on } => {
            draw_sleep_moon_icon(
                dst,
                cw,
                ch,
                icx,
                icy,
                if on { [186, 146, 255, 255] } else { [204, 212, 228, 215] },
            );
            text.draw(
                dst,
                cw,
                ch,
                text.font_semi_12,
                if on { "Do Not Disturb ON" } else { "Do Not Disturb OFF" },
                bar_x as i32,
                icy as i32 - 8,
                if on { [228, 210, 255, 255] } else { [218, 224, 238, 225] },
            );
        }
        OsdKind::EnergySaver { on } => {
            draw_energy_leaf_icon(
                dst,
                cw,
                ch,
                icx,
                icy,
                if on { [72, 232, 128, 255] } else { [204, 212, 228, 215] },
            );
            text.draw(
                dst,
                cw,
                ch,
                text.font_semi_12,
                if on { "Energy Saver ON" } else { "Energy Saver OFF" },
                bar_x as i32,
                icy as i32 - 8,
                if on { [136, 246, 172, 255] } else { [218, 224, 238, 225] },
            );
        }
        OsdKind::NightLight { on } => {
            draw_night_light_icon(
                dst,
                cw,
                ch,
                icx,
                icy,
                if on { [255, 186, 86, 255] } else { [204, 212, 228, 215] },
            );
            text.draw(
                dst,
                cw,
                ch,
                text.font_semi_12,
                if on { "Night Light ON" } else { "Night Light OFF" },
                bar_x as i32,
                icy as i32 - 8,
                if on { [255, 212, 140, 255] } else { [218, 224, 238, 225] },
            );
        }
        OsdKind::KeepAwake { ref label } => {
            let on = !label.ends_with("OFF");
            draw_keep_awake_icon(
                dst,
                cw,
                ch,
                icx,
                icy,
                if on { [255, 218, 92, 255] } else { [204, 212, 228, 215] },
            );
            text.draw_clipped(
                dst,
                cw,
                ch,
                text.font_semi_12,
                label,
                bar_x as i32,
                icy as i32 - 8,
                (cw - bar_x as i32 - 14).max(80),
                if on { [255, 228, 128, 255] } else { [218, 224, 238, 225] },
            );
        }
        OsdKind::AiQuota { ref label, low } => {
            let (bg_c, star_c, txt_c) = if low {
                ([255, 92, 72, 54], [255, 138, 112, 255], [255, 214, 200, 255])
            } else {
                ([48, 209, 88, 52], [96, 240, 146, 255], [214, 252, 228, 255])
            };
            fill_rrect(dst, cw, ch, icx - 8.5, icy - 8.5, 17.0, 17.0, 8.5, bg_c);
            draw_segment(dst, cw, ch, icx, icy - 4.2, icx, icy + 4.2, 0.9, star_c);
            draw_segment(dst, cw, ch, icx - 4.2, icy, icx + 4.2, icy, 0.9, star_c);
            fill_rrect(dst, cw, ch, icx - 1.5, icy - 1.5, 3.0, 3.0, 1.5, star_c);
            text.draw_clipped(
                dst,
                cw,
                ch,
                text.font_reg_11,
                label,
                bar_x as i32,
                icy as i32 - 7,
                (cw - bar_x as i32 - 14).max(80),
                txt_c,
            );
        }
    }
}

// ============================================================================
// Liquid-Glass Dynamic AI Limit Monitor Popup (Codex, Antigravity, Claude, Grok)
// ============================================================================

pub const AI_W: i32 = 360;
pub const AI_H: i32 = 488;
const AI_PAD: i32 = 12;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AiPage {
    Monitor,
    Setup,
    GrokConfig,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GrokField {
    None,
    TeamId,
    MgmtKey,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AiHit {
    None,
    RefreshBtn,
    SetupBtn,
    BackBtn,
    DoneSetupBtn,
    ToggleCollapse(AiProvider),
    CardLogin(AiProvider),
    SetupToggle(AiProvider),
    SetupAction(AiProvider),
    ToggleDockDot,
    ToggleShowDelta,
    ToggleShowPace,
    GrokOpenConsole,
    GrokTeamField,
    GrokKeyField,
    GrokSaveBtn,
}

fn ai_refresh_rect() -> [f32; 4] {
    [270.0, 24.0, 28.0, 26.0]
}
fn ai_setup_btn_rect() -> [f32; 4] {
    [304.0, 24.0, 28.0, 26.0]
}
fn ai_back_rect() -> [f32; 4] {
    [24.0, 24.0, 28.0, 26.0]
}
fn ai_setup_row_rect(i: usize) -> [f32; 4] {
    [24.0, 64.0 + (i as f32) * 62.0, 312.0, 56.0]
}
fn ai_setup_toggle_rect(i: usize) -> [f32; 4] {
    let r = ai_setup_row_rect(i);
    [r[0] + r[2] - 46.0, r[1] + 7.0, 36.0, 18.0]
}
fn ai_setup_action_rect(i: usize) -> [f32; 4] {
    let r = ai_setup_row_rect(i);
    [r[0] + r[2] - 70.0, r[1] + 30.0, 60.0, 20.0]
}
fn ai_opt_row_rect(i: usize) -> [f32; 4] {
    [30.0, 336.0 + (i as f32) * 24.0, 300.0, 22.0]
}
fn ai_done_setup_rect() -> [f32; 4] {
    [24.0, 418.0, 312.0, 30.0]
}
fn ai_grok_console_rect() -> [f32; 4] {
    [24.0, 128.0, 312.0, 28.0]
}
fn ai_grok_team_rect() -> [f32; 4] {
    [24.0, 186.0, 312.0, 32.0]
}
fn ai_grok_key_rect() -> [f32; 4] {
    [24.0, 248.0, 312.0, 32.0]
}
fn ai_grok_save_rect() -> [f32; 4] {
    [24.0, 304.0, 312.0, 34.0]
}

fn ai_bar_height(has_reset: bool) -> f32 {
    if has_reset {
        41.0
    } else {
        30.0
    }
}

fn ai_card_height(q: &ProviderQuota, collapsed: bool) -> f32 {
    if collapsed {
        34.0
    } else if q.bars.is_empty() {
        72.0
    } else {
        let bars_h: f32 = q.bars.iter().map(|b| ai_bar_height(!b.reset_text.is_empty())).sum();
        34.0 + bars_h + 8.0
    }
}

fn draw_ai_refresh_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    let radius = 4.8;
    let stroke = 0.85;
    let end = PI * 11.0 / 6.0;
    let (sin_end, cos_end) = end.sin_cos();
    let tip_x = cx + radius * cos_end;
    let tip_y = cy + radius * sin_end;

    // Counterparts on either side of the clockwise tangent form the arrowhead.
    draw_arc(dst, cw, ch, cx, cy, radius, stroke, PI / 6.0, end, col);
    draw_segment(dst, cw, ch, tip_x - 2.2, tip_y - 0.6, tip_x, tip_y, stroke, col);
    draw_segment(dst, cw, ch, tip_x + 0.6, tip_y - 2.2, tip_x, tip_y, stroke, col);
}

/// Fuel-gauge remaining-capacity color: plenty left -> accent/emerald, low (<=40%) -> amber, critical (<=15%) -> red.
fn ai_remaining_bar_color(rem_pct: f32, accent: [u8; 4]) -> [u8; 4] {
    if rem_pct <= 15.0 {
        [255, 92, 92, 255]
    } else if rem_pct <= 40.0 {
        [255, 186, 64, 255]
    } else if rem_pct >= 70.0 {
        accent
    } else {
        [52, 211, 128, 255]
    }
}

pub fn ai_max_scroll(cfg: &AiMonitorConfig, quotas: &[ProviderQuota; 4]) -> usize {
    let enabled = cfg.enabled_providers();
    if enabled.len() <= 1 {
        return 0;
    }
    let mut s = 0usize;
    while s + 1 < enabled.len() {
        let mut cy = 66.0f32;
        let mut fits_all = true;
        for (k, p) in enabled.iter().copied().skip(s).enumerate() {
            let h = ai_card_height(&quotas[p.idx()], cfg.collapsed[p.idx()]);
            if cy + h > 450.0 && k > 0 {
                fits_all = false;
                break;
            }
            cy += h + 8.0;
        }
        if fits_all {
            break;
        }
        s += 1;
    }
    s
}

pub fn ai_popup_hit_test(
    x: i32,
    y: i32,
    page: AiPage,
    cfg: &AiMonitorConfig,
    quotas: &[ProviderQuota; 4],
    scroll: usize,
) -> AiHit {
    match page {
        AiPage::Monitor => {
            if cal_hit_rect(x, y, ai_refresh_rect()) {
                return AiHit::RefreshBtn;
            }
            if cal_hit_rect(x, y, ai_setup_btn_rect()) {
                return AiHit::SetupBtn;
            }
            let scroll = scroll.min(ai_max_scroll(cfg, quotas));
            let enabled = cfg.enabled_providers();
            let mut cy = 66.0f32;
            let mut drawn = 0usize;
            for p in enabled.into_iter().skip(scroll) {
                let collapsed = cfg.collapsed[p.idx()];
                let q = &quotas[p.idx()];
                let ch_card = ai_card_height(q, collapsed);
                if cy + ch_card > 450.0 && drawn > 0 {
                    break;
                }
                // Entire header row (or entire collapsed pill) toggles shrink/expand
                let hdr_rect = [24.0, cy, 312.0, if collapsed { ch_card } else { 32.0 }];
                if cal_hit_rect(x, y, hdr_rect) {
                    return AiHit::ToggleCollapse(p);
                }
                if !collapsed && q.error.is_some() {
                    let btn = [252.0, cy + 36.0, 72.0, 24.0];
                    if cal_hit_rect(x, y, btn) {
                        return AiHit::CardLogin(p);
                    }
                }
                cy += ch_card + 8.0;
                drawn += 1;
            }
            AiHit::None
        }
        AiPage::Setup => {
            if cfg.any_enabled() && cal_hit_rect(x, y, ai_back_rect()) {
                return AiHit::BackBtn;
            }
            for (i, p) in AiProvider::ALL.iter().copied().enumerate() {
                if cal_hit_rect(x, y, ai_setup_action_rect(i)) {
                    return AiHit::SetupAction(p);
                }
                if cal_hit_rect(x, y, ai_setup_toggle_rect(i))
                    || cal_hit_rect(x, y, ai_setup_row_rect(i))
                {
                    return AiHit::SetupToggle(p);
                }
            }
            if cal_hit_rect(x, y, ai_opt_row_rect(0)) {
                return AiHit::ToggleDockDot;
            }
            if cal_hit_rect(x, y, ai_opt_row_rect(1)) {
                return AiHit::ToggleShowDelta;
            }
            if cal_hit_rect(x, y, ai_opt_row_rect(2)) {
                return AiHit::ToggleShowPace;
            }
            if cfg.any_enabled() && cal_hit_rect(x, y, ai_done_setup_rect()) {
                return AiHit::DoneSetupBtn;
            }
            AiHit::None
        }
        AiPage::GrokConfig => {
            if cal_hit_rect(x, y, ai_back_rect()) {
                return AiHit::BackBtn;
            }
            if cal_hit_rect(x, y, ai_grok_console_rect()) {
                return AiHit::GrokOpenConsole;
            }
            if cal_hit_rect(x, y, ai_grok_team_rect()) {
                return AiHit::GrokTeamField;
            }
            if cal_hit_rect(x, y, ai_grok_key_rect()) {
                return AiHit::GrokKeyField;
            }
            if cal_hit_rect(x, y, ai_grok_save_rect()) {
                return AiHit::GrokSaveBtn;
            }
            AiHit::None
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn render_ai_popup(
    dst: &mut [u8],
    page: AiPage,
    cfg: &AiMonitorConfig,
    auth_states: [AuthStatus; 4],
    cli_installed: [bool; 4],
    quotas: &[ProviderQuota; 4],
    scroll: usize,
    grok_field: GrokField,
    grok_team_draft: &str,
    grok_key_draft: &str,
    hover: AiHit,
    text: &TextPainter,
) {
    let cw = AI_W;
    let ch = AI_H;
    let px = AI_PAD as f32;
    let py = AI_PAD as f32;
    let pw = (cw - AI_PAD * 2) as f32;
    let ph = (ch - AI_PAD * 2) as f32;

    blit_cached_liquid_glass_panel(&POPUP_GLASS_CACHE, dst, cw, ch, px, py, pw, ph, 20.0, 0.92);

    match page {
        AiPage::Monitor => {
            let now_u = now_unix_secs();
            // Header: Title + Refresh + Manage Providers Gear
            text.draw(dst, cw, ch, text.font_bold_13, "AI Limit Monitor", 26, 28, [248, 250, 255, 255]);

            let rr = ai_refresh_rect();
            fill_rrect(
                dst,
                cw,
                ch,
                rr[0],
                rr[1],
                rr[2],
                rr[3],
                9.0,
                if hover == AiHit::RefreshBtn { [255, 255, 255, 36] } else { [255, 255, 255, 16] },
            );
            draw_ai_refresh_icon(
                dst,
                cw,
                ch,
                rr[0] + rr[2] * 0.5,
                rr[1] + rr[3] * 0.5,
                if hover == AiHit::RefreshBtn { [252, 254, 255, 255] } else { [218, 226, 240, 225] },
            );

            let rs = ai_setup_btn_rect();
            fill_rrect(
                dst,
                cw,
                ch,
                rs[0],
                rs[1],
                rs[2],
                rs[3],
                9.0,
                if hover == AiHit::SetupBtn { [255, 255, 255, 36] } else { [255, 255, 255, 16] },
            );
            draw_gear_icon(
                dst,
                cw,
                ch,
                rs[0] + rs[2] * 0.5,
                rs[1] + rs[3] * 0.5,
                if hover == AiHit::SetupBtn { [252, 254, 255, 255] } else { [218, 226, 240, 225] },
            );

            fill_rrect(dst, cw, ch, 24.0, 56.0, 312.0, 1.0, 0.5, [255, 255, 255, 24]);

            let scroll = scroll.min(ai_max_scroll(cfg, quotas));
            let enabled = cfg.enabled_providers();
            let mut cy = 66.0f32;
            let mut drawn = 0usize;
            for p in enabled.iter().copied().skip(scroll) {
                let collapsed = cfg.collapsed[p.idx()];
                let q = &quotas[p.idx()];
                let card_h = ai_card_height(q, collapsed);
                if cy + card_h > 450.0 && drawn > 0 {
                    break;
                }
                let accent = p.accent();
                let hdr_hov = hover == AiHit::ToggleCollapse(p);
                let card_bg = if collapsed {
                    if hdr_hov { [255, 255, 255, 24] } else { [255, 255, 255, 11] }
                } else {
                    [255, 255, 255, 14]
                };
                fill_rrect(dst, cw, ch, 24.0, cy, 312.0, card_h, 13.0, card_bg);
                fill_rrect(dst, cw, ch, 34.0, cy, 292.0, 1.0, 0.5, [255, 255, 255, if collapsed { 24 } else { 32 }]);

                // Subtle header highlight when hovering to shrink/expand
                if !collapsed && hdr_hov {
                    fill_rrect(dst, cw, ch, 26.0, cy + 2.0, 308.0, 28.0, 10.0, [255, 255, 255, 14]);
                }

                // Crisp shrink/expand chevron (`▾` expanded, `▸` collapsed)
                let chev_col = if hdr_hov { [248, 250, 255, 245] } else { [184, 196, 218, 195] };
                let chx = 36.5f32;
                let chy = cy + 16.5;
                if collapsed {
                    draw_segment(dst, cw, ch, chx - 1.5, chy - 3.2, chx + 2.0, chy, 0.85, chev_col);
                    draw_segment(dst, cw, ch, chx + 2.0, chy, chx - 1.5, chy + 3.2, 0.85, chev_col);
                } else {
                    draw_segment(dst, cw, ch, chx - 3.2, chy - 1.5, chx, chy + 2.0, 0.85, chev_col);
                    draw_segment(dst, cw, ch, chx, chy + 2.0, chx + 3.2, chy - 1.5, 0.85, chev_col);
                }

                // Colored provider accent dot + Name
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    46.0,
                    cy + 13.0,
                    7.0,
                    7.0,
                    3.5,
                    if collapsed { [accent[0], accent[1], accent[2], 145] } else { accent },
                );
                text.draw(
                    dst,
                    cw,
                    ch,
                    text.font_semi_12,
                    p.name(),
                    59,
                    cy as i32 + 9,
                    if collapsed { [204, 212, 228, 215] } else { [246, 249, 255, 252] },
                );

                // Right badge: "Paused" when collapsed (skipped on refresh!), or live Plan badge when expanded
                if collapsed {
                    let lbl = "Paused";
                    let (bw, _) = text.measure(text.font_small_10, lbl);
                    let pw_b = (bw as f32 + 12.0).clamp(44.0, 74.0);
                    let px_b = 326.0 - pw_b;
                    fill_rrect(dst, cw, ch, px_b, cy + 9.0, pw_b, 16.0, 8.0, [255, 255, 255, 18]);
                    text.draw_centered(
                        dst,
                        cw,
                        ch,
                        text.font_small_10,
                        lbl,
                        px_b + pw_b * 0.5,
                        cy as i32 + 10,
                        [178, 188, 208, 210],
                    );
                } else if q.loading && !q.bars.is_empty() {
                    let lbl = "Updating...";
                    let (bw, _) = text.measure(text.font_small_10, lbl);
                    let pw_b = (bw as f32 + 12.0).clamp(58.0, 96.0);
                    let px_b = 326.0 - pw_b;
                    fill_rrect(
                        dst,
                        cw,
                        ch,
                        px_b,
                        cy + 9.0,
                        pw_b,
                        16.0,
                        8.0,
                        [10, 132, 255, 68],
                    );
                    text.draw_centered(
                        dst,
                        cw,
                        ch,
                        text.font_small_10,
                        lbl,
                        px_b + pw_b * 0.5,
                        cy as i32 + 10,
                        [162, 220, 255, 255],
                    );
                } else if !q.plan_badge.is_empty() {
                    let (bw, _) = text.measure(text.font_small_10, &q.plan_badge);
                    let pw_b = (bw as f32 + 12.0).clamp(36.0, 96.0);
                    let px_b = 326.0 - pw_b;
                    fill_rrect(
                        dst,
                        cw,
                        ch,
                        px_b,
                        cy + 9.0,
                        pw_b,
                        16.0,
                        8.0,
                        [accent[0], accent[1], accent[2], 44],
                    );
                    text.draw_centered(
                        dst,
                        cw,
                        ch,
                        text.font_small_10,
                        &q.plan_badge,
                        px_b + pw_b * 0.5,
                        cy as i32 + 10,
                        [242, 248, 255, 245],
                    );
                }

                if !collapsed {
                    if q.loading && q.bars.is_empty() {
                        text.draw(
                            dst,
                            cw,
                            ch,
                            text.font_reg_11,
                            "Fetching live limits...",
                            36,
                            cy as i32 + 38,
                            [146, 204, 255, 225],
                        );
                    } else if q.bars.is_empty() && q.error.is_some() {
                        let err = q.error.as_deref().unwrap_or("");
                        text.draw_clipped(
                            dst,
                            cw,
                            ch,
                            text.font_small_10,
                            err,
                            36,
                            cy as i32 + 40,
                            210,
                            [255, 178, 152, 235],
                        );
                        let btn = [252.0, cy + 36.0, 72.0, 24.0];
                        let b_hov = hover == AiHit::CardLogin(p);
                        fill_rrect(
                            dst,
                            cw,
                            ch,
                            btn[0],
                            btn[1],
                            btn[2],
                            btn[3],
                            8.0,
                            if b_hov { [30, 148, 255, 235] } else { [10, 132, 255, 185] },
                        );
                        text.draw_centered(
                            dst,
                            cw,
                            ch,
                            text.font_small_10,
                            if p == AiProvider::Grok {
                                "Configure"
                            } else if !cli_installed[p.idx()] {
                                "Install"
                            } else {
                                "Login"
                            },
                            btn[0] + btn[2] * 0.5,
                            btn[1] as i32 + 5,
                            [255, 255, 255, 255],
                        );
                    } else {
                        let mut by = cy + 34.0;
                        for bar in &q.bars {
                            let (vw, _) = text.measure(text.font_small_10, &bar.value_text);
                            let val_x = (324 - vw).max(200);
                            let mut lbl_max_w = 195;
                            if cfg.show_delta {
                                if let Some(d) = bar.delta_pct {
                                    let d_str = if d > 0 { format!("(+{d}%)") } else { format!("({d}%)") };
                                    let (dw, _) = text.measure(text.font_small_10, &d_str);
                                    let d_x = val_x - dw - 5;
                                    if d_x > 165 {
                                        let d_col = if d > 0 {
                                            [96, 238, 152, 235]
                                        } else {
                                            [255, 196, 118, 220]
                                        };
                                        text.draw(dst, cw, ch, text.font_small_10, &d_str, d_x, by as i32 + 1, d_col);
                                        lbl_max_w = (d_x - 42).clamp(110, 195);
                                    }
                                }
                            }
                            text.draw_clipped(
                                dst,
                                cw,
                                ch,
                                text.font_reg_11,
                                &bar.label,
                                36,
                                by as i32,
                                lbl_max_w,
                                [226, 232, 246, 238],
                            );
                            let val_col = match bar.rem_pct {
                                Some(pct) => ai_remaining_bar_color(pct, [168, 224, 255, 255]),
                                None => [186, 234, 206, 245],
                            };
                            text.draw(
                                dst,
                                cw,
                                ch,
                                text.font_small_10,
                                &bar.value_text,
                                val_x,
                                by as i32 + 1,
                                val_col,
                            );

                            // Remaining-capacity fuel gauge bar (100% = full, 0% = empty)
                            let track_x = 36.0f32;
                            let track_y = by + 16.0;
                            let track_w = 288.0f32;
                            fill_rrect(dst, cw, ch, track_x, track_y, track_w, 4.5, 2.25, [255, 255, 255, 22]);
                            if let Some(pct) = bar.rem_pct {
                                let fill_col = ai_remaining_bar_color(pct, accent);
                                let fw = ((pct.clamp(0.0, 100.0) / 100.0) * track_w).max(if pct > 0.5 { 4.5 } else { 0.0 });
                                if fw > 0.5 {
                                    fill_rrect(dst, cw, ch, track_x, track_y, fw, 4.5, 2.25, fill_col);
                                }
                            }

                            let live_rst = bar.live_reset_text(now_u);
                            let pace_opt = if cfg.show_pace { bar.pace_info(now_u) } else { None };
                            if !live_rst.is_empty() {
                                text.draw_clipped(
                                    dst,
                                    cw,
                                    ch,
                                    text.font_small_10,
                                    &live_rst,
                                    36,
                                    by as i32 + 23,
                                    if pace_opt.is_some() { 215 } else { 288 },
                                    [162, 174, 198, 192],
                                );
                            }
                            if let Some(pace) = pace_opt {
                                let plbl = pace.label();
                                let (pbg, pfg) = pace.colors();
                                let (pw_txt, _) = text.measure(text.font_small_10, plbl);
                                let pw_pill = (pw_txt as f32 + 10.0).clamp(34.0, 62.0);
                                let px_pill = 324.0 - pw_pill;
                                fill_rrect(dst, cw, ch, px_pill, by + 23.0, pw_pill, 13.5, 6.75, pbg);
                                text.draw_centered(
                                    dst,
                                    cw,
                                    ch,
                                    text.font_small_10,
                                    plbl,
                                    px_pill + pw_pill * 0.5,
                                    by as i32 + 23,
                                    pfg,
                                );
                            }
                            by += ai_bar_height(!bar.reset_text.is_empty());
                        }
                    }
                }

                cy += card_h + 8.0;
                drawn += 1;
            }

            let foot = if enabled.len() > drawn || scroll > 0 {
                format!("Showing {}-{} of {} · Scroll for more", scroll + 1, scroll + drawn, enabled.len())
            } else {
                "Click a header to shrink/pause · ↻ Refresh · ⚙ Manage".to_string()
            };
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_small_10,
                &foot,
                cw as f32 * 0.5,
                456,
                [168, 178, 198, 190],
            );
        }

        AiPage::Setup => {
            let has_any = cfg.any_enabled();
            if has_any {
                let rb = ai_back_rect();
                if hover == AiHit::BackBtn {
                    fill_rrect(dst, cw, ch, rb[0], rb[1], rb[2], rb[3], 9.0, [255, 255, 255, 32]);
                }
                draw_back_arrow_icon(
                    dst,
                    cw,
                    ch,
                    rb[0] + rb[2] * 0.5,
                    rb[1] + rb[3] * 0.5,
                    [242, 246, 252, 255],
                );
                text.draw(dst, cw, ch, text.font_bold_13, "Manage AI Providers", 58, 28, [248, 250, 255, 255]);
            } else {
                text.draw(dst, cw, ch, text.font_bold_13, "Connect AI Providers", 26, 28, [248, 250, 255, 255]);
                fill_rrect(dst, cw, ch, 268.0, 27.0, 64.0, 20.0, 10.0, [10, 132, 255, 76]);
                text.draw_centered(dst, cw, ch, text.font_small_10, "Pick 1–4", 300.0, 30, [168, 220, 255, 255]);
            }
            fill_rrect(dst, cw, ch, 24.0, 56.0, 312.0, 1.0, 0.5, [255, 255, 255, 24]);

            for (i, p) in AiProvider::ALL.iter().copied().enumerate() {
                let r = ai_setup_row_rect(i);
                let on = cfg.enabled[p.idx()];
                let det = auth_states[p.idx()] == AuthStatus::Detected;
                let row_hov = hover == AiHit::SetupToggle(p);
                let accent = p.accent();

                let bg = if on {
                    if row_hov { [accent[0], accent[1], accent[2], 42] } else { [accent[0], accent[1], accent[2], 24] }
                } else if row_hov {
                    [255, 255, 255, 24]
                } else {
                    [255, 255, 255, 13]
                };
                fill_rrect(dst, cw, ch, r[0], r[1], r[2], r[3], 12.0, bg);
                // Left accent stripe
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    r[0] + 6.0,
                    r[1] + 8.0,
                    3.0,
                    r[3] - 16.0,
                    1.5,
                    if on { accent } else { [accent[0], accent[1], accent[2], 125] },
                );

                text.draw(
                    dst,
                    cw,
                    ch,
                    text.font_semi_12,
                    p.name(),
                    r[0] as i32 + 17,
                    r[1] as i32 + 7,
                    [246, 249, 255, 250],
                );

                // Live local-detection status badge next to title
                let (nw, _) = text.measure(text.font_semi_12, p.name());
                let badge_x = r[0] + 22.0 + nw as f32;
                let badge_lbl = if det { "Detected" } else { "Not linked" };
                let (bw, _) = text.measure(text.font_small_10, badge_lbl);
                let badge_w = (bw as f32 + 10.0).min((r[0] + r[2] - 54.0 - badge_x).max(0.0));
                if badge_w >= 40.0 {
                    fill_rrect(
                        dst,
                        cw,
                        ch,
                        badge_x,
                        r[1] + 8.0,
                        badge_w,
                        15.0,
                        7.5,
                        if det { [46, 204, 113, 62] } else { [255, 255, 255, 20] },
                    );
                    text.draw_centered(
                        dst,
                        cw,
                        ch,
                        text.font_small_10,
                        badge_lbl,
                        badge_x + badge_w * 0.5,
                        r[1] as i32 + 9,
                        if det { [134, 248, 176, 255] } else { [186, 196, 214, 195] },
                    );
                }

                // Helpful credential hint line
                text.draw_clipped(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    p.auth_hint(),
                    r[0] as i32 + 17,
                    r[1] as i32 + 32,
                    214,
                    [174, 186, 208, 195],
                );

                // Enable toggle switch top-right
                let sw = ai_setup_toggle_rect(i);
                draw_toggle_switch(dst, cw, ch, sw, on, row_hov);

                // Action button bottom-right (`Install` / `Login` / `Relogin` / `API Key`)
                let ab = ai_setup_action_rect(i);
                let a_hov = hover == AiHit::SetupAction(p);
                let a_lbl = if p == AiProvider::Grok {
                    "API Key"
                } else if det {
                    "Relogin"
                } else if !cli_installed[p.idx()] {
                    "Install"
                } else {
                    "Login"
                };
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    ab[0],
                    ab[1],
                    ab[2],
                    ab[3],
                    7.0,
                    if a_hov { [255, 255, 255, 38] } else { [255, 255, 255, 18] },
                );
                text.draw_centered(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    a_lbl,
                    ab[0] + ab[2] * 0.5,
                    ab[1] as i32 + 3,
                    [232, 238, 250, 235],
                );
            }

            // Display Options card (`y = 314..410`)
            fill_rrect(dst, cw, ch, 24.0, 314.0, 312.0, 96.0, 12.0, [255, 255, 255, 13]);
            fill_rrect(dst, cw, ch, 34.0, 314.0, 292.0, 1.0, 0.5, [255, 255, 255, 28]);
            text.draw(
                dst,
                cw,
                ch,
                text.font_small_10,
                "Display Options",
                36,
                319,
                [176, 190, 214, 215],
            );
            let opts = [
                ("Dock Status Dot (Active Pool)", cfg.show_dock_dot, AiHit::ToggleDockDot),
                ("Session Delta (-6% / +84%)", cfg.show_delta, AiHit::ToggleShowDelta),
                ("Burn-Rate Pace (Chill / Fast)", cfg.show_pace, AiHit::ToggleShowPace),
            ];
            for (i, (lbl, is_on, hit_id)) in opts.into_iter().enumerate() {
                let rr = ai_opt_row_rect(i);
                let hov = hover == hit_id;
                if hov {
                    fill_rrect(dst, cw, ch, rr[0], rr[1], rr[2], rr[3], 7.0, [255, 255, 255, 20]);
                }
                text.draw(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    lbl,
                    rr[0] as i32 + 6,
                    rr[1] as i32 + 4,
                    [232, 238, 250, 240],
                );
                let sw = [rr[0] + rr[2] - 36.0, rr[1] + 3.0, 30.0, 16.0];
                draw_toggle_switch(dst, cw, ch, sw, is_on, hov);
            }

            // Bottom CTA Button
            let db = ai_done_setup_rect();
            if has_any {
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    db[0],
                    db[1],
                    db[2],
                    db[3],
                    10.0,
                    if hover == AiHit::DoneSetupBtn { [30, 148, 255, 245] } else { [10, 132, 255, 215] },
                );
                text.draw_centered(
                    dst,
                    cw,
                    ch,
                    text.font_semi_12,
                    "View Live Limits",
                    db[0] + db[2] * 0.5,
                    db[1] as i32 + 7,
                    [255, 255, 255, 255],
                );
            } else {
                fill_rrect(dst, cw, ch, db[0], db[1], db[2], db[3], 10.0, [255, 255, 255, 14]);
                text.draw_centered(
                    dst,
                    cw,
                    ch,
                    text.font_reg_11,
                    "Toggle any provider above to start monitoring",
                    db[0] + db[2] * 0.5,
                    db[1] as i32 + 7,
                    [176, 188, 210, 195],
                );
            }

            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_small_10,
                "Quotas fetch only when opened · 0% idle network & RAM",
                cw as f32 * 0.5,
                456,
                [162, 174, 196, 185],
            );
        }

        AiPage::GrokConfig => {
            let rb = ai_back_rect();
            if hover == AiHit::BackBtn {
                fill_rrect(dst, cw, ch, rb[0], rb[1], rb[2], rb[3], 9.0, [255, 255, 255, 32]);
            }
            draw_back_arrow_icon(
                dst,
                cw,
                ch,
                rb[0] + rb[2] * 0.5,
                rb[1] + rb[3] * 0.5,
                [242, 246, 252, 255],
            );
            text.draw(dst, cw, ch, text.font_bold_13, "Grok (xAI) Setup", 58, 28, [248, 250, 255, 255]);
            fill_rrect(dst, cw, ch, 24.0, 56.0, 312.0, 1.0, 0.5, [255, 255, 255, 24]);

            // Honest info note
            fill_rrect(dst, cw, ch, 24.0, 66.0, 312.0, 54.0, 12.0, [255, 255, 255, 14]);
            text.draw(
                dst,
                cw,
                ch,
                text.font_small_10,
                "Consumer grok.com has no public quota API. Enter",
                36,
                75,
                [206, 216, 234, 225],
            );
            text.draw(
                dst,
                cw,
                ch,
                text.font_small_10,
                "your xAI Console Team ID + Management Key below.",
                36,
                92,
                [206, 216, 234, 225],
            );

            let rc = ai_grok_console_rect();
            fill_rrect(
                dst,
                cw,
                ch,
                rc[0],
                rc[1],
                rc[2],
                rc[3],
                9.0,
                if hover == AiHit::GrokOpenConsole { [255, 255, 255, 34] } else { [255, 255, 255, 16] },
            );
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_reg_11,
                "Open xAI Console (console.x.ai)",
                rc[0] + rc[2] * 0.5,
                rc[1] as i32 + 6,
                [146, 210, 255, 250],
            );

            // Team ID field
            text.draw(dst, cw, ch, text.font_small_10, "Team ID (Ctrl+V to paste)", 26, 169, [186, 198, 218, 220]);
            let rt = ai_grok_team_rect();
            let t_act = grok_field == GrokField::TeamId;
            fill_rrect(
                dst,
                cw,
                ch,
                rt[0],
                rt[1],
                rt[2],
                rt[3],
                9.0,
                if t_act { [10, 132, 255, 44] } else if hover == AiHit::GrokTeamField { [255, 255, 255, 24] } else { [255, 255, 255, 14] },
            );
            if t_act {
                fill_rrect(dst, cw, ch, rt[0] + 6.0, rt[1] + rt[3] - 1.5, rt[2] - 12.0, 1.5, 0.75, [48, 168, 255, 235]);
            }
            let t_disp = if t_act {
                format!("{grok_team_draft}|")
            } else if grok_team_draft.is_empty() {
                "e.g. team_01abc...".to_string()
            } else {
                grok_team_draft.to_string()
            };
            text.draw_clipped(
                dst,
                cw,
                ch,
                text.font_reg_11,
                &t_disp,
                rt[0] as i32 + 10,
                rt[1] as i32 + 8,
                rt[2] as i32 - 20,
                if grok_team_draft.is_empty() && !t_act { [162, 174, 196, 165] } else { [248, 250, 255, 255] },
            );

            // Management Key field (masked cleanly for privacy!)
            text.draw(dst, cw, ch, text.font_small_10, "Management API Key (Ctrl+V to paste)", 26, 231, [186, 198, 218, 220]);
            let rk = ai_grok_key_rect();
            let k_act = grok_field == GrokField::MgmtKey;
            fill_rrect(
                dst,
                cw,
                ch,
                rk[0],
                rk[1],
                rk[2],
                rk[3],
                9.0,
                if k_act { [10, 132, 255, 44] } else if hover == AiHit::GrokKeyField { [255, 255, 255, 24] } else { [255, 255, 255, 14] },
            );
            if k_act {
                fill_rrect(dst, cw, ch, rk[0] + 6.0, rk[1] + rk[3] - 1.5, rk[2] - 12.0, 1.5, 0.75, [48, 168, 255, 235]);
            }
            let k_masked = if grok_key_draft.is_empty() {
                if k_act { "|".to_string() } else { "Paste xAI Management Key...".to_string() }
            } else {
                let n = grok_key_draft.chars().count();
                let tail: String = grok_key_draft.chars().skip(n.saturating_sub(4)).collect();
                let dots = "•".repeat(n.saturating_sub(4).min(18));
                if k_act { format!("{dots}{tail}|") } else { format!("{dots}{tail}") }
            };
            text.draw_clipped(
                dst,
                cw,
                ch,
                text.font_reg_11,
                &k_masked,
                rk[0] as i32 + 10,
                rk[1] as i32 + 8,
                rk[2] as i32 - 20,
                if grok_key_draft.is_empty() && !k_act { [162, 174, 196, 165] } else { [248, 250, 255, 255] },
            );

            // Save & Connect button
            let rsave = ai_grok_save_rect();
            let ready = !grok_team_draft.trim().is_empty() && !grok_key_draft.trim().is_empty();
            fill_rrect(
                dst,
                cw,
                ch,
                rsave[0],
                rsave[1],
                rsave[2],
                rsave[3],
                10.0,
                if ready {
                    if hover == AiHit::GrokSaveBtn { [30, 148, 255, 245] } else { [10, 132, 255, 215] }
                } else {
                    [255, 255, 255, 18]
                },
            );
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_semi_12,
                "Save & Connect Grok",
                rsave[0] + rsave[2] * 0.5,
                rsave[1] as i32 + 9,
                if ready { [255, 255, 255, 255] } else { [180, 192, 212, 185] },
            );

            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_small_10,
                "Saved locally in %APPDATA%\\lucent-rust\\ai_monitor.txt",
                cw as f32 * 0.5,
                413,
                [162, 174, 196, 180],
            );
        }
    }
}

// ============================================================================
// Liquid-Glass Screen Time Today Popup
// ============================================================================

pub const USAGE_W: i32 = 344;
pub const USAGE_H: i32 = 398;
const USAGE_PAD: i32 = 12;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UsageHit {
    None,
    ResetBtn,
}

fn usage_reset_rect() -> [f32; 4] {
    [262.0, 25.0, 58.0, 24.0]
}

pub fn usage_popup_hit_test(x: i32, y: i32) -> UsageHit {
    if cal_hit_rect(x, y, usage_reset_rect()) {
        UsageHit::ResetBtn
    } else {
        UsageHit::None
    }
}

pub unsafe fn render_usage_popup(
    dst: &mut [u8],
    total_secs: u32,
    rows: &[AppUsageRow],
    icons: &mut IconCache,
    hover: UsageHit,
    text: &TextPainter,
) {
    let cw = USAGE_W;
    let ch = USAGE_H;
    let px = USAGE_PAD as f32;
    let py = USAGE_PAD as f32;
    let pw = (cw - USAGE_PAD * 2) as f32;
    let ph = (ch - USAGE_PAD * 2) as f32;

    blit_cached_liquid_glass_panel(&POPUP_GLASS_CACHE, dst, cw, ch, px, py, pw, ph, 20.0, 0.92);

    // Header
    text.draw(dst, cw, ch, text.font_bold_13, "Screen Time Today", 26, 28, [248, 250, 255, 255]);
    let rr = usage_reset_rect();
    fill_rrect(
        dst,
        cw,
        ch,
        rr[0],
        rr[1],
        rr[2],
        rr[3],
        9.0,
        if hover == UsageHit::ResetBtn {
            [255, 255, 255, 36]
        } else {
            [255, 255, 255, 16]
        },
    );
    text.draw_centered(
        dst,
        cw,
        ch,
        text.font_small_10,
        "Reset",
        rr[0] + rr[2] * 0.5,
        rr[1] as i32 + 5,
        [226, 232, 245, 230],
    );

    // Hero Total Active Time Card
    fill_rrect(dst, cw, ch, 24.0, 58.0, 296.0, 62.0, 14.0, [255, 255, 255, 16]);
    fill_rrect(dst, cw, ch, 34.0, 58.0, 276.0, 1.0, 0.5, [255, 255, 255, 38]);
    let total_str = format_duration_short(total_secs);
    text.draw(dst, cw, ch, text.font_hero_26, &total_str, 38, 64, [248, 250, 255, 255]);
    text.draw(
        dst,
        cw,
        ch,
        text.font_small_10,
        "Active desktop time · pauses automatically when idle",
        39,
        98,
        [176, 188, 210, 195],
    );

    if rows.is_empty() || total_secs == 0 {
        text.draw_centered(
            dst,
            cw,
            ch,
            text.font_semi_12,
            "Tracking active apps...",
            cw as f32 * 0.5,
            236,
            [200, 208, 224, 195],
        );
    } else {
        const BAR_COLORS: [[u8; 4]; 6] = [
            [48, 176, 255, 245],  // Lucent Blue
            [64, 216, 196, 245],  // Aqua Teal
            [168, 128, 255, 245], // Soft Purple
            [72, 224, 132, 245],  // Emerald Green
            [255, 186, 74, 245],  // Warm Amber
            [255, 118, 132, 245], // Soft Coral
        ];
        let max_secs = rows.first().map(|r| r.secs).unwrap_or(1).max(1) as f32;
        for (i, row) in rows.iter().take(6).enumerate() {
            let ry = 130.0 + (i as f32) * 40.0;
            fill_rrect(dst, cw, ch, 24.0, ry, 296.0, 34.0, 10.0, [255, 255, 255, 12]);

            if let Some(icon) = icons.get_or_extract(&row.key, &row.launch_path, null_mut()) {
                blit_icon_scaled(dst, cw, ch, icon, 32.0, ry + 7.0, 20.0);
            } else {
                fill_rrect(dst, cw, ch, 32.0, ry + 7.0, 20.0, 20.0, 5.0, BAR_COLORS[i % 6]);
            }

            text.draw_clipped(
                dst,
                cw,
                ch,
                text.font_reg_11,
                &row.label,
                60,
                ry as i32 + 4,
                160,
                [242, 246, 255, 245],
            );

            let pct = ((row.secs as f32 / total_secs as f32) * 100.0).round() as u32;
            let dur = format!("{} · {}%", format_duration_short(row.secs), pct);
            let (dw, _) = text.measure(text.font_small_10, &dur);
            text.draw(
                dst,
                cw,
                ch,
                text.font_small_10,
                &dur,
                (310 - dw).max(180),
                ry as i32 + 5,
                [198, 208, 226, 215],
            );

            // Proportional rounded bar
            let bx = 60.0f32;
            let by = ry + 23.0;
            let bw = 250.0f32;
            fill_rrect(dst, cw, ch, bx, by, bw, 4.5, 2.25, [255, 255, 255, 22]);
            let fw = ((row.secs as f32 / max_secs) * bw).clamp(6.0, bw);
            fill_rrect(dst, cw, ch, bx, by, fw, 4.5, 2.25, BAR_COLORS[i % 6]);
        }
    }
}

// ============================================================================
// Floating Liquid-Glass Reminder Alarm Popup (Non-Focus-Stealing, On-Demand DIB)
// ============================================================================

pub const REM_W: i32 = 356;
pub const REM_H: i32 = 128;
const REM_PAD: i32 = 10;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ReminderPopupHit {
    None,
    Close,
    Done,
    Snooze,
    Dismiss,
}

fn rem_close_rect() -> [f32; 4] {
    [308.0, 20.0, 24.0, 24.0]
}
fn rem_done_rect() -> [f32; 4] {
    [24.0, 83.0, 92.0, 24.0]
}
fn rem_snooze_rect() -> [f32; 4] {
    [124.0, 83.0, 118.0, 24.0]
}
fn rem_dismiss_rect() -> [f32; 4] {
    [250.0, 83.0, 82.0, 24.0]
}

pub fn reminder_popup_hit_test(x: i32, y: i32) -> ReminderPopupHit {
    if cal_hit_rect(x, y, rem_close_rect()) {
        return ReminderPopupHit::Close;
    }
    if cal_hit_rect(x, y, rem_dismiss_rect()) {
        return ReminderPopupHit::Dismiss;
    }
    if cal_hit_rect(x, y, rem_done_rect()) {
        return ReminderPopupHit::Done;
    }
    if cal_hit_rect(x, y, rem_snooze_rect()) {
        return ReminderPopupHit::Snooze;
    }
    ReminderPopupHit::None
}

pub unsafe fn render_reminder_popup(
    dst: &mut [u8],
    item: &ReminderItem,
    use_24h: bool,
    snooze_mins: u8,
    hover: ReminderPopupHit,
    text: &TextPainter,
) {
    let cw = REM_W;
    let ch = REM_H;
    let px = REM_PAD as f32;
    let py = REM_PAD as f32;
    let pw = (cw - REM_PAD * 2) as f32;
    let ph = (ch - REM_PAD * 2) as f32;

    // Fresh obsidian Liquid-Glass card (on-demand 356x128 DIB freed immediately on close -> 0 MB idle!)
    let s = render_scale();
    dst.fill(0);
    draw_liquid_glass_panel(
        dst,
        scale_px(cw),
        scale_px(ch),
        px * s,
        py * s,
        pw * s,
        ph * s,
        18.0 * s,
        0.94,
        s,
    );

    // Subtle accent top glow strip
    fill_rrect(dst, cw, ch, 48.0, py, pw - 76.0, 1.5, 0.75, [96, 194, 255, 160]);

    // Glowing Bell Badge on left
    fill_rrect(dst, cw, ch, 24.0, 24.0, 34.0, 34.0, 11.0, [10, 132, 255, 86]);
    fill_rrect(dst, cw, ch, 30.0, 24.0, 22.0, 1.0, 0.5, [156, 224, 255, 160]);
    draw_bell_icon(dst, cw, ch, 41.0, 41.0, [238, 248, 255, 255]);

    // Header: "Reminder · 2:30 PM"
    let hdr = match item.time_hm {
        Some(hm) => format!("Reminder · {}", format_hm(hm, use_24h)),
        None => "Reminder".to_string(),
    };
    text.draw(
        dst,
        cw,
        ch,
        text.font_small_10,
        &hdr,
        68,
        24,
        [142, 208, 255, 245],
    );

    // Reminder Title Body
    text.draw_clipped(
        dst,
        cw,
        ch,
        text.font_bold_13,
        &item.text,
        68,
        40,
        234,
        [248, 250, 255, 255],
    );

    // Top-right close `×`
    let rc = rem_close_rect();
    let close_hov = hover == ReminderPopupHit::Close;
    if close_hov {
        fill_rrect(dst, cw, ch, rc[0], rc[1], rc[2], rc[3], 7.0, [255, 255, 255, 28]);
    }
    let ccx = rc[0] + rc[2] * 0.5;
    let ccy = rc[1] + rc[3] * 0.5;
    let xcol = if close_hov {
        [255, 255, 255, 245]
    } else {
        [192, 202, 222, 185]
    };
    draw_segment(dst, cw, ch, ccx - 3.5, ccy - 3.5, ccx + 3.5, ccy + 3.5, 0.85, xcol);
    draw_segment(dst, cw, ch, ccx + 3.5, ccy - 3.5, ccx - 3.5, ccy + 3.5, 0.85, xcol);

    // Divider
    fill_rrect(dst, cw, ch, 24.0, 73.0, 308.0, 1.0, 0.5, [255, 255, 255, 22]);

    // Action 1: Done (Green)
    let r_done = rem_done_rect();
    fill_rrect(
        dst,
        cw,
        ch,
        r_done[0],
        r_done[1],
        r_done[2],
        r_done[3],
        8.0,
        if hover == ReminderPopupHit::Done {
            [56, 218, 118, 238]
        } else {
            [42, 192, 98, 200]
        },
    );
    let dkx = r_done[0] + 19.0;
    let dky = r_done[1] + 12.0;
    draw_segment(dst, cw, ch, dkx - 3.2, dky + 0.2, dkx - 0.8, dky + 2.8, 0.95, [255, 255, 255, 255]);
    draw_segment(dst, cw, ch, dkx - 0.8, dky + 2.8, dkx + 3.6, dky - 2.8, 0.95, [255, 255, 255, 255]);
    text.draw(
        dst,
        cw,
        ch,
        text.font_reg_11,
        "Done",
        r_done[0] as i32 + 32,
        r_done[1] as i32 + 4,
        [255, 255, 255, 255],
    );

    // Action 2: Snooze +Xm (Blue)
    let r_snz = rem_snooze_rect();
    fill_rrect(
        dst,
        cw,
        ch,
        r_snz[0],
        r_snz[1],
        r_snz[2],
        r_snz[3],
        8.0,
        if hover == ReminderPopupHit::Snooze {
            [32, 152, 255, 240]
        } else {
            [10, 132, 255, 195]
        },
    );
    let snz_lbl = format!("Snooze +{snooze_mins}m");
    text.draw_centered(
        dst,
        cw,
        ch,
        text.font_reg_11,
        &snz_lbl,
        r_snz[0] + r_snz[2] * 0.5,
        r_snz[1] as i32 + 4,
        [255, 255, 255, 255],
    );

    // Action 3: Dismiss (Subtle Glass)
    let r_dis = rem_dismiss_rect();
    fill_rrect(
        dst,
        cw,
        ch,
        r_dis[0],
        r_dis[1],
        r_dis[2],
        r_dis[3],
        8.0,
        if hover == ReminderPopupHit::Dismiss {
            [255, 255, 255, 38]
        } else {
            [255, 255, 255, 18]
        },
    );
    text.draw_centered(
        dst,
        cw,
        ch,
        text.font_reg_11,
        "Dismiss",
        r_dis[0] + r_dis[2] * 0.5,
        r_dis[1] as i32 + 4,
        [226, 232, 245, 235],
    );
}

// ============================================================================
// Isle-Style Dynamic-Island Floating Top Media Pill (Compact <-> Expanded Morph)
// ============================================================================

pub const MEDIA_W: i32 = 340;
pub const MEDIA_H: i32 = 128;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MediaDrawerMode {
    Closed,
    Speed,
    Quality,
    Settings,
}

/// All runtime view state required to render and hit-test the Dynamic-Island Floating Media Pill.
pub struct MediaPillView<'a> {
    pub drawer: MediaDrawerMode,
    pub subtitle_line: Option<&'a str>,
    pub subtitle_is_cc: bool,
    pub speed_rate: f32,
    pub speed_max: f32, // 2.0, 3.0 (default), 4.0, or 5.0
    pub speed_dragging: bool,
    pub lyrics_mode: u8, // 0=Off, 1=Auto (Songs), 2=Always On
    pub auto_pip: bool,
    pub ambient_glow: bool,
    pub click_focus: bool,
    pub always_show: bool,
    pub bridge_connected: bool,
    pub cc_available: bool,
    pub cc_on: bool,
    pub quality_raw: &'a str,
    pub quality_label: &'a str,
    pub quality_options: &'a [String],
    pub quality_option_labels: &'a [String],
    pub quality_switching: bool,
    pub pip_active: bool,
}

impl Default for MediaPillView<'_> {
    fn default() -> Self {
        Self {
            drawer: MediaDrawerMode::Closed,
            subtitle_line: None,
            subtitle_is_cc: false,
            speed_rate: 1.0,
            speed_max: 3.0,
            speed_dragging: false,
            lyrics_mode: 1,
            auto_pip: true,
            ambient_glow: true,
            click_focus: true,
            always_show: false,
            bridge_connected: false,
            cc_available: false,
            cc_on: false,
            quality_raw: "auto",
            quality_label: "Auto",
            quality_options: &[],
            quality_option_labels: &[],
            quality_switching: false,
            pip_active: false,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MediaPillHit {
    None,
    Body,
    SeekBar,
    Prev,
    PlayPause,
    Next,
    Dismiss,
    PipBtn,
    CcBtn,
    QualityBtn,
    SpeedBadge,
    SettingsBtn,
    SpeedMaxCycle,
    SpeedMinus,
    SpeedSlider,
    SpeedPlus,
    SpeedPreset(u8),
    QualityOption(u8),
    LyricsMode(u8),
    ToggleAutoPip,
    ToggleAmbientGlow,
    ToggleClickFocus,
    ToggleAlwaysShow,
    SetupBridge,
}

pub fn media_speed_presets(max_speed: f32) -> [f32; 5] {
    if max_speed <= 2.05 {
        [0.75, 1.0, 1.25, 1.5, 2.0]
    } else if max_speed <= 3.05 {
        [1.0, 1.25, 1.5, 2.0, 3.0]
    } else if max_speed <= 4.05 {
        [1.0, 1.5, 2.0, 3.0, 4.0]
    } else {
        [1.0, 1.5, 2.0, 3.5, 5.0]
    }
}

pub fn media_default_quality_tokens() -> [&'static str; 6] {
    ["auto", "hd2160", "hd1440", "hd1080", "hd720", "large"]
}

pub fn media_pill_canvas_h(drawer: MediaDrawerMode, has_sub: bool) -> i32 {
    let sub_h = if has_sub { 18 } else { 0 };
    match drawer {
        MediaDrawerMode::Closed => MEDIA_H + sub_h,
        MediaDrawerMode::Speed => 218 + sub_h,
        MediaDrawerMode::Quality => 214 + sub_h,
        MediaDrawerMode::Settings => 314 + sub_h,
    }
}

fn media_sub_off(has_sub: bool) -> f32 {
    if has_sub { 18.0 } else { 0.0 }
}

fn media_dismiss_rect() -> [f32; 4] {
    [296.0, 16.0, 22.0, 22.0]
}
fn media_seek_rect(has_sub: bool) -> [f32; 4] {
    [54.0, 52.0 + media_sub_off(has_sub), 232.0, 20.0]
}
fn media_pip_rect(has_sub: bool) -> [f32; 4] {
    [20.0, 80.0 + media_sub_off(has_sub), 24.0, 24.0]
}
fn media_cc_rect(has_sub: bool) -> [f32; 4] {
    [47.0, 80.0 + media_sub_off(has_sub), 24.0, 24.0]
}
fn media_quality_btn_rect(has_sub: bool) -> [f32; 4] {
    [74.0, 80.0 + media_sub_off(has_sub), 42.0, 24.0]
}
fn media_prev_rect(has_sub: bool) -> [f32; 4] {
    [120.0, 80.0 + media_sub_off(has_sub), 30.0, 24.0]
}
fn media_play_rect(has_sub: bool) -> [f32; 4] {
    [154.0, 80.0 + media_sub_off(has_sub), 50.0, 24.0]
}
fn media_next_rect(has_sub: bool) -> [f32; 4] {
    [208.0, 80.0 + media_sub_off(has_sub), 30.0, 24.0]
}
fn media_speed_badge_rect(has_sub: bool) -> [f32; 4] {
    [244.0, 80.0 + media_sub_off(has_sub), 42.0, 24.0]
}
fn media_settings_rect(has_sub: bool) -> [f32; 4] {
    [290.0, 80.0 + media_sub_off(has_sub), 26.0, 24.0]
}

fn media_drawer_y0(has_sub: bool) -> f32 {
    114.0 + media_sub_off(has_sub)
}
fn media_speed_max_rect(has_sub: bool) -> [f32; 4] {
    [250.0, media_drawer_y0(has_sub) + 5.0, 68.0, 19.0]
}
fn media_speed_minus_rect(has_sub: bool) -> [f32; 4] {
    [20.0, media_drawer_y0(has_sub) + 29.0, 24.0, 22.0]
}
fn media_speed_slider_rect(has_sub: bool) -> [f32; 4] {
    [48.0, media_drawer_y0(has_sub) + 28.0, 242.0, 24.0]
}
fn media_speed_plus_rect(has_sub: bool) -> [f32; 4] {
    [294.0, media_drawer_y0(has_sub) + 29.0, 24.0, 22.0]
}
fn media_speed_preset_rect(idx: u8, has_sub: bool) -> [f32; 4] {
    [
        20.0 + idx as f32 * 60.5,
        media_drawer_y0(has_sub) + 57.0,
        56.0,
        22.0,
    ]
}
fn media_quality_opt_rect(idx: u8, has_sub: bool) -> [f32; 4] {
    let col = (idx % 3) as f32;
    let row = (idx / 3) as f32;
    [
        20.0 + col * 101.0,
        media_drawer_y0(has_sub) + 30.0 + row * 28.0,
        96.0,
        23.0,
    ]
}
fn media_lyrics_seg_rect(idx: u8, has_sub: bool) -> [f32; 4] {
    [
        176.0 + idx as f32 * 48.0,
        media_drawer_y0(has_sub) + 10.0,
        46.0,
        21.0,
    ]
}
fn media_pref_toggle_rect(row: u8, has_sub: bool) -> [f32; 4] {
    let y = media_drawer_y0(has_sub) + 38.0 + row as f32 * 26.0;
    [270.0, y, 48.0, 21.0]
}
fn media_bridge_setup_rect(has_sub: bool) -> [f32; 4] {
    [224.0, media_drawer_y0(has_sub) + 148.0, 94.0, 22.0]
}
fn media_quality_bridge_rect(has_sub: bool) -> [f32; 4] {
    [224.0, media_drawer_y0(has_sub) + 4.0, 94.0, 20.0]
}

pub fn media_seek_frac_from_x(x: i32) -> f32 {
    ((x as f32 - 58.0) / 224.0).clamp(0.0, 1.0)
}

pub fn media_speed_from_x(x: i32, max_speed: f32) -> f32 {
    let frac = ((x as f32 - 54.0) / 230.0).clamp(0.0, 1.0);
    let raw = 0.5 + frac * (max_speed.max(1.0) - 0.5);
    // Snap cleanly to 0.05x increments (0.50x .. max_speed)
    ((raw * 20.0).round() / 20.0).clamp(0.5, max_speed.max(1.0))
}

/// Returns the active logical bounding rect `[x, y, w, h]` of the Dynamic-Island pill at morph `t` (0..=1).
/// Used for `WM_NCHITTEST` pass-through so transparent corners NEVER block clicks on browser tabs!
pub fn media_pill_active_rect(expand_t: f32, drawer: MediaDrawerMode, has_sub: bool) -> [f32; 4] {
    let sub_off = media_sub_off(has_sub);
    match drawer {
        MediaDrawerMode::Speed => return [12.0, 8.0, 316.0, 198.0 + sub_off],
        MediaDrawerMode::Quality => return [12.0, 8.0, 316.0, 194.0 + sub_off],
        MediaDrawerMode::Settings => return [12.0, 8.0, 316.0, 294.0 + sub_off],
        MediaDrawerMode::Closed => {}
    }
    let t = expand_t.clamp(0.0, 1.0);
    let cw0 = if has_sub { 278.0 } else { 228.0 };
    let ch0 = if has_sub { 50.0 } else { 36.0 };
    let w = cw0 + (316.0 - cw0) * t;
    let h = ch0 + ((106.0 + sub_off) - ch0) * t;
    let x = (MEDIA_W as f32 - w) * 0.5;
    [x, 8.0, w, h]
}

pub fn media_pill_hit_test(
    x: i32,
    y: i32,
    expand_t: f32,
    can_seek: bool,
    drawer: MediaDrawerMode,
    has_sub: bool,
    bridge_connected: bool,
    quality_opt_count: usize,
    quality_switching: bool,
) -> MediaPillHit {
    let active = media_pill_active_rect(expand_t, drawer, has_sub);
    if !cal_hit_rect(x, y, active) {
        return MediaPillHit::None;
    }
    let drawer_open = drawer != MediaDrawerMode::Closed;
    if drawer_open || expand_t >= 0.45 {
        if cal_hit_rect(x, y, media_dismiss_rect()) {
            return MediaPillHit::Dismiss;
        }
        if can_seek && cal_hit_rect(x, y, media_seek_rect(has_sub)) {
            return MediaPillHit::SeekBar;
        }
        if cal_hit_rect(x, y, media_pip_rect(has_sub)) {
            return MediaPillHit::PipBtn;
        }
        if cal_hit_rect(x, y, media_cc_rect(has_sub)) {
            return MediaPillHit::CcBtn;
        }
        if cal_hit_rect(x, y, media_quality_btn_rect(has_sub)) {
            return MediaPillHit::QualityBtn;
        }
        if cal_hit_rect(x, y, media_prev_rect(has_sub)) {
            return MediaPillHit::Prev;
        }
        if cal_hit_rect(x, y, media_play_rect(has_sub)) {
            return MediaPillHit::PlayPause;
        }
        if cal_hit_rect(x, y, media_next_rect(has_sub)) {
            return MediaPillHit::Next;
        }
        if cal_hit_rect(x, y, media_speed_badge_rect(has_sub)) {
            return MediaPillHit::SpeedBadge;
        }
        if cal_hit_rect(x, y, media_settings_rect(has_sub)) {
            return MediaPillHit::SettingsBtn;
        }
    }
    match drawer {
        MediaDrawerMode::Speed => {
            if cal_hit_rect(x, y, media_speed_max_rect(has_sub)) {
                return MediaPillHit::SpeedMaxCycle;
            }
            if cal_hit_rect(x, y, media_speed_minus_rect(has_sub)) {
                return MediaPillHit::SpeedMinus;
            }
            if cal_hit_rect(x, y, media_speed_slider_rect(has_sub)) {
                return MediaPillHit::SpeedSlider;
            }
            if cal_hit_rect(x, y, media_speed_plus_rect(has_sub)) {
                return MediaPillHit::SpeedPlus;
            }
            for i in 0..5u8 {
                if cal_hit_rect(x, y, media_speed_preset_rect(i, has_sub)) {
                    return MediaPillHit::SpeedPreset(i);
                }
            }
            if (y as f32) >= media_drawer_y0(has_sub) {
                return MediaPillHit::None;
            }
        }
        MediaDrawerMode::Quality => {
            if !bridge_connected && cal_hit_rect(x, y, media_quality_bridge_rect(has_sub)) {
                return MediaPillHit::SetupBridge;
            }
            if !quality_switching {
                let n = if bridge_connected && quality_opt_count > 0 {
                    quality_opt_count.min(6)
                } else {
                    6
                };
                for i in 0..n as u8 {
                    if cal_hit_rect(x, y, media_quality_opt_rect(i, has_sub)) {
                        return MediaPillHit::QualityOption(i);
                    }
                }
            }
            if (y as f32) >= media_drawer_y0(has_sub) {
                return MediaPillHit::None;
            }
        }
        MediaDrawerMode::Settings => {
            for i in 0..3u8 {
                if cal_hit_rect(x, y, media_lyrics_seg_rect(i, has_sub)) {
                    return MediaPillHit::LyricsMode(i);
                }
            }
            if cal_hit_rect(x, y, media_pref_toggle_rect(0, has_sub)) {
                return MediaPillHit::ToggleAutoPip;
            }
            if cal_hit_rect(x, y, media_pref_toggle_rect(1, has_sub)) {
                return MediaPillHit::ToggleAmbientGlow;
            }
            if cal_hit_rect(x, y, media_pref_toggle_rect(2, has_sub)) {
                return MediaPillHit::ToggleClickFocus;
            }
            if cal_hit_rect(x, y, media_pref_toggle_rect(3, has_sub)) {
                return MediaPillHit::ToggleAlwaysShow;
            }
            if cal_hit_rect(x, y, media_bridge_setup_rect(has_sub)) {
                return MediaPillHit::SetupBridge;
            }
            if (y as f32) >= media_drawer_y0(has_sub) {
                return MediaPillHit::None;
            }
        }
        MediaDrawerMode::Closed => {}
    }
    MediaPillHit::Body
}

fn draw_live_eq_bars(
    dst: &mut [u8],
    cw: i32,
    ch: i32,
    cx: f32,
    bottom_y: f32,
    playing: bool,
    phase: f32,
    col: [u8; 4],
) {
    let heights = if playing {
        [
            4.5 + 4.8 * (0.5 + 0.5 * (phase).sin()),
            5.5 + 5.5 * (0.5 + 0.5 * (phase * 1.35 + 1.4).sin()),
            4.0 + 4.5 * (0.5 + 0.5 * (phase * 1.15 + 2.7).sin()),
        ]
    } else {
        [4.5, 7.0, 4.5]
    };
    for (i, h) in heights.iter().enumerate() {
        let bx = cx - 6.0 + (i as f32) * 4.5;
        fill_rrect(dst, cw, ch, bx, bottom_y - *h, 2.5, *h, 1.25, col);
    }
}

fn draw_pip_icon(dst: &mut [u8], cw: i32, ch: i32, cx: f32, cy: f32, col: [u8; 4]) {
    stroke_rrect(dst, cw, ch, cx - 6.2, cy - 4.6, 12.4, 9.2, 2.0, 0.9, col);
    fill_rrect(dst, cw, ch, cx + 0.4, cy + 0.0, 4.4, 3.3, 0.9, col);
}

/// Blits a premultiplied BGRA bitmap clipped smoothly inside a rounded rectangle of any `(dst_w, dst_h)`!
fn blit_bgra_rounded_rect(
    dst: &mut [u8],
    cw: i32,
    ch: i32,
    src: &[u8],
    sw: i32,
    sh: i32,
    dst_x: f32,
    dst_y: f32,
    dst_w: f32,
    dst_h: f32,
    radius: f32,
) {
    let s = render_scale();
    let pw = scale_px(cw);
    let ph = scale_px(ch);
    let dx0 = dst_x * s;
    let dy0 = dst_y * s;
    let dw = dst_w * s;
    let dh = dst_h * s;
    let rad = (radius * s).min(dw.min(dh) * 0.5);
    let x0 = (dx0.floor() as i32).max(0);
    let y0 = (dy0.floor() as i32).max(0);
    let x1 = ((dx0 + dw).ceil() as i32).min(pw - 1);
    let y1 = ((dy0 + dh).ceil() as i32).min(ph - 1);
    if x0 > x1 || y0 > y1 || sw <= 0 || sh <= 0 {
        return;
    }
    let cx = dx0 + dw * 0.5;
    let cy = dy0 + dh * 0.5;
    let hx = dw * 0.5;
    let hy = dh * 0.5;
    let inv_x = sw as f32 / dw;
    let inv_y = sh as f32 / dh;

    for py in y0..=y1 {
        let v = (py as f32 + 0.5 - dy0) * inv_y - 0.5;
        let sy0 = (v.floor() as i32).clamp(0, sh - 1);
        let sy1 = (sy0 + 1).min(sh - 1);
        let fy = (v - sy0 as f32).clamp(0.0, 1.0);
        let row0 = (sy0 * sw * 4) as usize;
        let row1 = (sy1 * sw * 4) as usize;
        let drow = (py * pw * 4) as usize;

        for px in x0..=x1 {
            let sd = sd_rbox((px as f32 + 0.5) - cx, (py as f32 + 0.5) - cy, hx, hy, rad);
            let cov = (0.5 - sd).clamp(0.0, 1.0);
            if cov <= 0.002 {
                continue;
            }
            let u = (px as f32 + 0.5 - dx0) * inv_x - 0.5;
            let sx0 = (u.floor() as i32).clamp(0, sw - 1);
            let sx1 = (sx0 + 1).min(sw - 1);
            let fx = (u - sx0 as f32).clamp(0.0, 1.0);

            let i00 = row0 + (sx0 * 4) as usize;
            let i10 = row0 + (sx1 * 4) as usize;
            let i01 = row1 + (sx0 * 4) as usize;
            let i11 = row1 + (sx1 * 4) as usize;
            let w00 = (1.0 - fx) * (1.0 - fy);
            let w10 = fx * (1.0 - fy);
            let w01 = (1.0 - fx) * fy;
            let w11 = fx * fy;

            let sb = (src[i00] as f32 * w00 + src[i10] as f32 * w10 + src[i01] as f32 * w01 + src[i11] as f32 * w11) * cov;
            let sg = (src[i00 + 1] as f32 * w00 + src[i10 + 1] as f32 * w10 + src[i01 + 1] as f32 * w01 + src[i11 + 1] as f32 * w11) * cov;
            let sr = (src[i00 + 2] as f32 * w00 + src[i10 + 2] as f32 * w10 + src[i01 + 2] as f32 * w01 + src[i11 + 2] as f32 * w11) * cov;
            let sa = ((src[i00 + 3] as f32 * w00 + src[i10 + 3] as f32 * w10 + src[i01 + 3] as f32 * w01 + src[i11 + 3] as f32 * w11) * cov / 255.0).clamp(0.0, 1.0);
            let inv_a = 1.0 - sa;
            let di = drow + (px * 4) as usize;
            dst[di] = (sb + dst[di] as f32 * inv_a).clamp(0.0, 255.0) as u8;
            dst[di + 1] = (sg + dst[di + 1] as f32 * inv_a).clamp(0.0, 255.0) as u8;
            dst[di + 2] = (sr + dst[di + 2] as f32 * inv_a).clamp(0.0, 255.0) as u8;
            dst[di + 3] = (sa * 255.0 + dst[di + 3] as f32 * inv_a).clamp(0.0, 255.0) as u8;
        }
    }
}

fn format_speed_short(rate: f32) -> String {
    let r = (rate * 100.0).round() as i32;
    if r % 100 == 0 {
        format!("{}x", r / 100)
    } else if r % 10 == 0 {
        format!("{:.1}x", rate)
    } else {
        format!("{:.2}x", rate)
    }
}

pub unsafe fn render_media_pill(
    dst: &mut [u8],
    media: &MediaSnapshot,
    expand_t: f32,
    eq_phase: f32,
    seek_override_ms: Option<u64>,
    hover: MediaPillHit,
    view: &MediaPillView<'_>,
    text: &TextPainter,
) {
    let has_sub = view.subtitle_line.is_some();
    let sub_off = media_sub_off(has_sub);
    let drawer_open = view.drawer != MediaDrawerMode::Closed;
    let cw = MEDIA_W;
    let ch = media_pill_canvas_h(view.drawer, has_sub);
    let t = if drawer_open {
        1.0
    } else {
        expand_t.clamp(0.0, 1.0)
    };
    let r_box = media_pill_active_rect(t, view.drawer, has_sub);
    let rad = if drawer_open { 20.0 } else { 18.0 + 2.0 * t };

    // Settled at compact (0.0) or expanded (1.0) -> ultra-fast cached memcpy (<0.08ms)!
    if t <= 0.005 || t >= 0.995 {
        blit_cached_liquid_glass_panel(
            &MEDIA_GLASS_CACHE,
            dst,
            cw,
            ch,
            r_box[0],
            r_box[1],
            r_box[2],
            r_box[3],
            rad,
            0.94,
        );
    } else {
        let s = render_scale();
        dst.fill(0);
        draw_liquid_glass_panel(
            dst,
            scale_px(cw),
            scale_px(ch),
            r_box[0] * s,
            r_box[1] * s,
            r_box[2] * s,
            r_box[3] * s,
            rad * s,
            0.94,
            s,
        );
    }

    // Dynamic ambient album-art color tint across the glass capsule when enabled
    let accent_rgb = media
        .art
        .as_ref()
        .filter(|_| view.ambient_glow)
        .map(|a| a.accent)
        .unwrap_or([36, 156, 255]);
    if view.ambient_glow {
        if let Some(ref art) = media.art {
            let [ar, ag, ab] = art.accent;
            fill_rrect(
                dst,
                cw,
                ch,
                r_box[0] + 1.5,
                r_box[1] + 1.5,
                r_box[2] - 3.0,
                r_box[3] - 3.0,
                (rad - 1.5).max(8.0),
                [ar, ag, ab, 24],
            );
            fill_rrect(
                dst,
                cw,
                ch,
                r_box[0] + rad,
                r_box[1] + 1.0,
                (r_box[2] - rad * 2.0).max(12.0),
                1.2,
                0.6,
                [ar, ag, ab, 145],
            );
        }
    }

    let title = if media.title.is_empty() {
        "Now Playing"
    } else {
        &media.title
    };

    if t < 0.48 && !drawer_open {
        // Compact Dynamic-Island Pill (with auto-fit thumbnail + optional live synced lyric line!)
        let top_row_y = r_box[1] + if has_sub { 5.0 } else { 7.0 };
        let text_x;
        if let Some(ref art) = media.art {
            let (aw, ah, ay, arad) = if art.w > art.h {
                (30.0f32, 18.0f32, top_row_y + 2.0, 5.0f32)
            } else if art.h > art.w {
                (17.0f32, 22.0f32, top_row_y, 5.0f32)
            } else {
                (22.0f32, 22.0f32, top_row_y, 6.5f32)
            };
            blit_bgra_rounded_rect(
                dst,
                cw,
                ch,
                &art.bgra,
                art.w,
                art.h,
                r_box[0] + 8.0,
                ay,
                aw,
                ah,
                arad,
            );
            stroke_rrect(
                dst,
                cw,
                ch,
                r_box[0] + 8.0,
                ay,
                aw,
                ah,
                arad,
                0.75,
                [255, 255, 255, 72],
            );
            text_x = r_box[0] as i32 + 14 + aw.round() as i32;
        } else {
            let eq_col = if media.playing {
                [88, 198, 255, 255]
            } else {
                [180, 192, 214, 210]
            };
            draw_live_eq_bars(
                dst,
                cw,
                ch,
                r_box[0] + 19.0,
                top_row_y + 17.0,
                media.playing,
                eq_phase,
                eq_col,
            );
            text_x = r_box[0] as i32 + 34;
        }

        let max_tw = (r_box[0] + r_box[2] - 28.0 - text_x as f32).max(40.0) as i32;
        text.draw_clipped(
            dst,
            cw,
            ch,
            text.font_reg_11,
            title,
            text_x,
            top_row_y as i32 + 3,
            max_tw,
            [246, 249, 255, 250],
        );

        let eq_col = if media.playing {
            [accent_rgb[0], accent_rgb[1], accent_rgb[2], 255]
        } else {
            [180, 192, 214, 180]
        };
        draw_live_eq_bars(
            dst,
            cw,
            ch,
            r_box[0] + r_box[2] - 16.0,
            top_row_y + 17.0,
            media.playing,
            eq_phase,
            eq_col,
        );

        if let Some(sub_line) = view.subtitle_line {
            let tag = if view.subtitle_is_cc {
                format!("CC  {sub_line}")
            } else {
                format!("♪ {sub_line}")
            };
            text.draw_clipped(
                dst,
                cw,
                ch,
                text.font_small_10,
                &tag,
                r_box[0] as i32 + 12,
                r_box[1] as i32 + 30,
                (r_box[2] - 24.0).max(60.0) as i32,
                [214, 232, 255, 238],
            );
        }
    } else {
        // Expanded Isle-Style Now Playing Card with Auto-Fit Art, Lyrics/CC Strip & Pro Controls
        let text_x: i32;
        if let Some(ref art) = media.art {
            let (ax, ay, aw, ah, arad) = if art.w > art.h {
                // 16:9 widescreen YouTube thumbnail -> full auto-fit width, ZERO cropped text!
                (20.0f32, 17.0f32, 56.0f32, 32.0f32, 7.0f32)
            } else if art.h > art.w {
                (22.0f32, 16.0f32, 26.0f32, 34.0f32, 6.5f32)
            } else {
                (20.0f32, 16.0f32, 34.0f32, 34.0f32, 8.5f32)
            };
            fill_rrect(
                dst,
                cw,
                ch,
                ax - 1.0,
                ay - 1.0,
                aw + 2.0,
                ah + 2.0,
                arad + 1.5,
                [accent_rgb[0], accent_rgb[1], accent_rgb[2], 56],
            );
            blit_bgra_rounded_rect(dst, cw, ch, &art.bgra, art.w, art.h, ax, ay, aw, ah, arad);
            stroke_rrect(dst, cw, ch, ax, ay, aw, ah, arad, 0.8, [255, 255, 255, 76]);
            text_x = (ax + aw + 9.0).round() as i32;
        } else {
            fill_rrect(dst, cw, ch, 20.0, 17.0, 32.0, 32.0, 9.0, [10, 132, 255, 86]);
            fill_rrect(dst, cw, ch, 26.0, 17.0, 20.0, 1.0, 0.5, [156, 224, 255, 160]);
            draw_live_eq_bars(
                dst,
                cw,
                ch,
                36.0,
                38.0,
                media.playing,
                eq_phase,
                [236, 248, 255, 255],
            );
            text_x = 61;
        }

        let max_title_w = (292 - text_x).max(60);
        text.draw_clipped(
            dst,
            cw,
            ch,
            text.font_semi_12,
            title,
            text_x,
            17,
            max_title_w,
            [248, 250, 255, 255],
        );
        let sub = if media.artist.is_empty() {
            if media.playing { "Playing" } else { "Paused" }
        } else {
            &media.artist
        };
        text.draw_clipped(
            dst,
            cw,
            ch,
            text.font_small_10,
            sub,
            text_x,
            34,
            max_title_w,
            [176, 192, 218, 220],
        );

        // Top-right `×` Dismiss button
        let rd = media_dismiss_rect();
        let d_hov = hover == MediaPillHit::Dismiss;
        if d_hov {
            fill_rrect(dst, cw, ch, rd[0], rd[1], rd[2], rd[3], 7.0, [255, 255, 255, 28]);
        }
        let dcx = rd[0] + rd[2] * 0.5;
        let dcy = rd[1] + rd[3] * 0.5;
        let xcol = if d_hov { [255, 255, 255, 245] } else { [186, 198, 218, 175] };
        draw_segment(dst, cw, ch, dcx - 3.2, dcy - 3.2, dcx + 3.2, dcy + 3.2, 0.85, xcol);
        draw_segment(dst, cw, ch, dcx + 3.2, dcy - 3.2, dcx - 3.2, dcy + 3.2, 0.85, xcol);

        // Optional Live Synced Lyrics or Live [CC] Caption Strip
        if let Some(sub_line) = view.subtitle_line {
            fill_rrect(
                dst,
                cw,
                ch,
                20.0,
                53.0,
                298.0,
                16.0,
                6.0,
                [accent_rgb[0], accent_rgb[1], accent_rgb[2], 32],
            );
            let label = if view.subtitle_is_cc {
                format!("CC  {sub_line}")
            } else {
                format!("♪ {sub_line}")
            };
            text.draw_clipped(
                dst,
                cw,
                ch,
                text.font_small_10,
                &label,
                26,
                54,
                286,
                [238, 246, 255, 245],
            );
        }

        // Interactive Timeline Scrubber (`0:07  ━━━━━━━━●──────────  15:22`)
        if media.duration_ms > 0 {
            let cur_ms = seek_override_ms.unwrap_or_else(|| media.live_position_ms());
            let frac = (cur_ms as f32 / media.duration_ms as f32).clamp(0.0, 1.0);
            let cur_lbl = format_media_time(cur_ms);
            let dur_lbl = format_media_time(media.duration_ms);
            let ty_txt = 56 + sub_off as i32;
            text.draw(dst, cw, ch, text.font_small_10, &cur_lbl, 22, ty_txt, [196, 208, 228, 220]);
            let (dw, _) = text.measure(text.font_small_10, &dur_lbl);
            text.draw(
                dst,
                cw,
                ch,
                text.font_small_10,
                &dur_lbl,
                (318 - dw).max(284),
                ty_txt,
                [172, 184, 206, 205],
            );

            let tx = 58.0f32;
            let ty = 60.0 + sub_off;
            let tw = 224.0f32;
            let active_seek = hover == MediaPillHit::SeekBar || seek_override_ms.is_some();
            fill_rrect(dst, cw, ch, tx, ty, tw, 4.5, 2.25, [255, 255, 255, 28]);
            let fw = (tw * frac).max(if frac > 0.005 { 4.5 } else { 0.0 });
            if fw > 0.5 {
                let bar_col = if active_seek {
                    [
                        accent_rgb[0].saturating_add(28),
                        accent_rgb[1].saturating_add(28),
                        accent_rgb[2].saturating_add(28),
                        255,
                    ]
                } else {
                    [accent_rgb[0], accent_rgb[1], accent_rgb[2], 245]
                };
                fill_rrect(dst, cw, ch, tx, ty, fw, 4.5, 2.25, bar_col);
            }
            let kx = tx + tw * frac;
            let kr = if active_seek { 5.2 } else { 4.2 };
            fill_rrect(
                dst,
                cw,
                ch,
                kx - kr,
                ty + 2.25 - kr,
                kr * 2.0,
                kr * 2.0,
                kr,
                [248, 252, 255, 255],
            );
        } else {
            fill_rrect(dst, cw, ch, 22.0, 62.0 + sub_off, 296.0, 1.0, 0.5, [255, 255, 255, 20]);
        }

        // Bottom-left PiP icon button
        let rpip = media_pip_rect(has_sub);
        let pip_bg = if view.pip_active {
            [10, 132, 255, 190]
        } else if hover == MediaPillHit::PipBtn {
            [255, 255, 255, 34]
        } else {
            [255, 255, 255, 14]
        };
        fill_rrect(dst, cw, ch, rpip[0], rpip[1], rpip[2], rpip[3], 7.0, pip_bg);
        let pip_ic = if view.pip_active || hover == MediaPillHit::PipBtn {
            [255, 255, 255, 250]
        } else if view.bridge_connected {
            [212, 224, 242, 225]
        } else {
            [156, 170, 194, 155]
        };
        draw_pip_icon(dst, cw, ch, rpip[0] + rpip[2] * 0.5, rpip[1] + rpip[3] * 0.5, pip_ic);

        // Bottom-left [CC] badge button (lights up blue when captions are ON!)
        let rcc = media_cc_rect(has_sub);
        let cc_bg = if view.cc_on {
            [10, 132, 255, 195]
        } else if hover == MediaPillHit::CcBtn {
            [255, 255, 255, 34]
        } else {
            [255, 255, 255, 14]
        };
        fill_rrect(dst, cw, ch, rcc[0], rcc[1], rcc[2], rcc[3], 7.0, cc_bg);
        let cc_fg = if view.cc_on || hover == MediaPillHit::CcBtn {
            [255, 255, 255, 255]
        } else if view.cc_available {
            [216, 228, 246, 225]
        } else {
            [144, 158, 182, 135]
        };
        let (ccw, _) = text.measure(text.font_small_10, "CC");
        text.draw(
            dst,
            cw,
            ch,
            text.font_small_10,
            "CC",
            (rcc[0] + (rcc[2] - ccw as f32) * 0.5).round() as i32,
            rcc[1] as i32 + 5,
            cc_fg,
        );

        // Bottom-left Dynamic Quality button:
        // - 720p/1080p -> micro "720p" / "1080p/60" at top + "HD" below
        // - 1440p -> micro "1440p/60" + "2K", 2160p -> "2160p/60" + "4K", 4320p -> "4320p/60" + "8K"
        // - 480p/360p/240p/144p/Auto -> single clean label (never fake "HD"!)
        // - While switching quality -> muted grey-ish disabled look
        let rqual = media_quality_btn_rect(has_sub);
        let qual_open = view.drawer == MediaDrawerMode::Quality;
        let (q_top, q_main) =
            crate::media_bridge::quality_button_parts(view.quality_raw, view.quality_label);
        let qual_active = !view.quality_switching
            && (qual_open || (view.bridge_connected && q_main != "Auto"));
        let qual_bg = if view.quality_switching {
            [130, 142, 162, 58]
        } else if qual_open {
            [10, 132, 255, 210]
        } else if qual_active {
            [10, 132, 255, 160]
        } else if hover == MediaPillHit::QualityBtn {
            [255, 255, 255, 34]
        } else {
            [255, 255, 255, 14]
        };
        fill_rrect(dst, cw, ch, rqual[0], rqual[1], rqual[2], rqual[3], 7.0, qual_bg);
        let q_fg = if view.quality_switching {
            [178, 190, 208, 175]
        } else if qual_active || hover == MediaPillHit::QualityBtn {
            [255, 255, 255, 255]
        } else if view.bridge_connected {
            [214, 226, 245, 225]
        } else {
            [156, 170, 194, 155]
        };
        if let Some(ref top_lbl) = q_top {
            let top_col = if view.quality_switching {
                [165, 176, 196, 160]
            } else {
                [226, 242, 255, 240]
            };
            let (tw, _) = text.measure(text.font_micro_8, top_lbl);
            text.draw(
                dst,
                cw,
                ch,
                text.font_micro_8,
                top_lbl,
                (rqual[0] + (rqual[2] - tw as f32) * 0.5).round() as i32,
                rqual[1] as i32 + 1,
                top_col,
            );
            let (mw, _) = text.measure(text.font_small_10, &q_main);
            text.draw(
                dst,
                cw,
                ch,
                text.font_small_10,
                &q_main,
                (rqual[0] + (rqual[2] - mw as f32) * 0.5).round() as i32,
                rqual[1] as i32 + 10,
                q_fg,
            );
        } else {
            let (qw, _) = text.measure(text.font_small_10, &q_main);
            text.draw(
                dst,
                cw,
                ch,
                text.font_small_10,
                &q_main,
                (rqual[0] + (rqual[2] - qw as f32) * 0.5).round() as i32,
                rqual[1] as i32 + 5,
                q_fg,
            );
        }

        // Prev (`⏮`)
        let rprev = media_prev_rect(has_sub);
        fill_rrect(
            dst,
            cw,
            ch,
            rprev[0],
            rprev[1],
            rprev[2],
            rprev[3],
            8.0,
            if hover == MediaPillHit::Prev { [255, 255, 255, 36] } else { [255, 255, 255, 14] },
        );
        let px_c = rprev[0] + rprev[2] * 0.5;
        let py_c = rprev[1] + rprev[3] * 0.5;
        let ic = [238, 244, 255, 245];
        fill_rrect(dst, cw, ch, px_c - 5.2, py_c - 4.0, 1.6, 8.0, 0.8, ic);
        draw_segment(dst, cw, ch, px_c - 2.6, py_c, px_c + 4.2, py_c - 4.0, 1.0, ic);
        draw_segment(dst, cw, ch, px_c - 2.6, py_c, px_c + 4.2, py_c + 4.0, 1.0, ic);
        draw_segment(dst, cw, ch, px_c + 4.2, py_c - 4.0, px_c + 4.2, py_c + 4.0, 1.0, ic);

        // Play / Pause (`⏯`)
        let rplay = media_play_rect(has_sub);
        fill_rrect(
            dst,
            cw,
            ch,
            rplay[0],
            rplay[1],
            rplay[2],
            rplay[3],
            9.0,
            if hover == MediaPillHit::PlayPause {
                [34, 154, 255, 245]
            } else {
                [10, 132, 255, 205]
            },
        );
        let plx = rplay[0] + rplay[2] * 0.5;
        let ply = rplay[1] + rplay[3] * 0.5;
        if media.playing {
            fill_rrect(dst, cw, ch, plx - 4.0, ply - 4.5, 2.6, 9.0, 1.1, [255, 255, 255, 255]);
            fill_rrect(dst, cw, ch, plx + 1.4, ply - 4.5, 2.6, 9.0, 1.1, [255, 255, 255, 255]);
        } else {
            draw_segment(dst, cw, ch, plx - 3.2, ply - 4.4, plx + 4.4, ply, 1.1, [255, 255, 255, 255]);
            draw_segment(dst, cw, ch, plx + 4.4, ply, plx - 3.2, ply + 4.4, 1.1, [255, 255, 255, 255]);
            draw_segment(dst, cw, ch, plx - 3.2, ply - 4.4, plx - 3.2, ply + 4.4, 1.1, [255, 255, 255, 255]);
        }

        // Next (`⏭`)
        let rnext = media_next_rect(has_sub);
        fill_rrect(
            dst,
            cw,
            ch,
            rnext[0],
            rnext[1],
            rnext[2],
            rnext[3],
            8.0,
            if hover == MediaPillHit::Next { [255, 255, 255, 36] } else { [255, 255, 255, 14] },
        );
        let nx_c = rnext[0] + rnext[2] * 0.5;
        let ny_c = rnext[1] + rnext[3] * 0.5;
        fill_rrect(dst, cw, ch, nx_c + 3.6, ny_c - 4.0, 1.6, 8.0, 0.8, ic);
        draw_segment(dst, cw, ch, nx_c + 2.6, ny_c, nx_c - 4.2, ny_c - 4.0, 1.0, ic);
        draw_segment(dst, cw, ch, nx_c + 2.6, ny_c, nx_c - 4.2, ny_c + 4.0, 1.0, ic);
        draw_segment(dst, cw, ch, nx_c - 4.2, ny_c - 4.0, nx_c - 4.2, ny_c + 4.0, 1.0, ic);

        // Bottom-right Speed pill (`1x` / `2.5x` / `3.5x`) -> opens focused Speed-only drawer!
        let rspd = media_speed_badge_rect(has_sub);
        let speed_open = view.drawer == MediaDrawerMode::Speed;
        let custom_spd = (view.speed_rate - 1.0).abs() > 0.02;
        let spd_bg = if speed_open {
            [10, 132, 255, 215]
        } else if custom_spd {
            [10, 132, 255, 180]
        } else if hover == MediaPillHit::SpeedBadge {
            [255, 255, 255, 34]
        } else {
            [255, 255, 255, 14]
        };
        fill_rrect(dst, cw, ch, rspd[0], rspd[1], rspd[2], rspd[3], 7.0, spd_bg);
        let spd_lbl = format_speed_short(view.speed_rate);
        let (spw, _) = text.measure(text.font_small_10, &spd_lbl);
        text.draw(
            dst,
            cw,
            ch,
            text.font_small_10,
            &spd_lbl,
            (rspd[0] + (rspd[2] - spw as f32) * 0.5).round() as i32,
            rspd[1] as i32 + 5,
            if speed_open || custom_spd || hover == MediaPillHit::SpeedBadge {
                [255, 255, 255, 255]
            } else {
                [214, 226, 245, 220]
            },
        );

        // Bottom-right Gear (`⚙`) Media Pill Settings Button -> opens Preferences-only drawer!
        let rgear = media_settings_rect(has_sub);
        let set_open = view.drawer == MediaDrawerMode::Settings;
        let gear_bg = if set_open {
            [10, 132, 255, 210]
        } else if hover == MediaPillHit::SettingsBtn {
            [255, 255, 255, 36]
        } else {
            [255, 255, 255, 14]
        };
        fill_rrect(dst, cw, ch, rgear[0], rgear[1], rgear[2], rgear[3], 7.0, gear_bg);
        let gear_ic = if set_open || hover == MediaPillHit::SettingsBtn {
            [255, 255, 255, 255]
        } else {
            [212, 224, 242, 220]
        };
        draw_gear_icon(dst, cw, ch, rgear[0] + rgear[2] * 0.5, rgear[1] + rgear[3] * 0.5, gear_ic);

        // =====================================================================
        // Focused Inline Mini-Drawers: Speed (`1x`), Quality (`HD`), Settings (`⚙`)
        // =====================================================================
        match view.drawer {
            MediaDrawerMode::Closed => {}
            MediaDrawerMode::Speed => {
                let y0 = media_drawer_y0(has_sub);
                fill_rrect(dst, cw, ch, 20.0, y0, 298.0, 1.0, 0.5, [255, 255, 255, 24]);

                // 1. Playback Speed Header + Current Value + Max Limit Cycle (`Max 3x` -> `5x`)
                text.draw(
                    dst,
                    cw,
                    ch,
                    text.font_semi_12,
                    "Playback Speed",
                    20,
                    y0 as i32 + 6,
                    [230, 238, 252, 240],
                );
                let cur_spd_txt = format!("{:.2}x", view.speed_rate);
                let (csw, _) = text.measure(text.font_semi_12, &cur_spd_txt);
                text.draw(
                    dst,
                    cw,
                    ch,
                    text.font_semi_12,
                    &cur_spd_txt,
                    (244 - csw).max(145),
                    y0 as i32 + 6,
                    [128, 204, 255, 255],
                );

                let rmax = media_speed_max_rect(has_sub);
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    rmax[0],
                    rmax[1],
                    rmax[2],
                    rmax[3],
                    6.5,
                    if hover == MediaPillHit::SpeedMaxCycle {
                        [255, 255, 255, 34]
                    } else {
                        [255, 255, 255, 16]
                    },
                );
                let max_lbl = format!("Max {:.0}x", view.speed_max);
                let (mlw, _) = text.measure(text.font_small_10, &max_lbl);
                text.draw(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    &max_lbl,
                    (rmax[0] + (rmax[2] - mlw as f32) * 0.5).round() as i32,
                    rmax[1] as i32 + 3,
                    [214, 228, 248, 235],
                );

                // 2. Speed Slider Row (`[-]`  ━━━━━━●──────  `[+]`)
                let rmin = media_speed_minus_rect(has_sub);
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    rmin[0],
                    rmin[1],
                    rmin[2],
                    rmin[3],
                    7.0,
                    if hover == MediaPillHit::SpeedMinus { [255, 255, 255, 36] } else { [255, 255, 255, 16] },
                );
                fill_rrect(dst, cw, ch, rmin[0] + 7.5, rmin[1] + 10.2, 9.0, 1.6, 0.8, [240, 246, 255, 245]);

                let rpls = media_speed_plus_rect(has_sub);
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    rpls[0],
                    rpls[1],
                    rpls[2],
                    rpls[3],
                    7.0,
                    if hover == MediaPillHit::SpeedPlus { [255, 255, 255, 36] } else { [255, 255, 255, 16] },
                );
                fill_rrect(dst, cw, ch, rpls[0] + 7.5, rpls[1] + 10.2, 9.0, 1.6, 0.8, [240, 246, 255, 245]);
                fill_rrect(dst, cw, ch, rpls[0] + 11.2, rpls[1] + 6.5, 1.6, 9.0, 0.8, [240, 246, 255, 245]);

                let stx = 54.0f32;
                let sty = y0 + 38.0;
                let stw = 230.0f32;
                let sfrac = ((view.speed_rate - 0.5) / (view.speed_max.max(1.0) - 0.5)).clamp(0.0, 1.0);
                fill_rrect(dst, cw, ch, stx, sty, stw, 4.5, 2.25, [255, 255, 255, 28]);
                let sfw = (stw * sfrac).max(4.5);
                fill_rrect(dst, cw, ch, stx, sty, sfw, 4.5, 2.25, [34, 154, 255, 245]);
                let skx = stx + stw * sfrac;
                let skr = if view.speed_dragging || hover == MediaPillHit::SpeedSlider { 5.8 } else { 4.8 };
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    skx - skr,
                    sty + 2.25 - skr,
                    skr * 2.0,
                    skr * 2.0,
                    skr,
                    [250, 252, 255, 255],
                );

                // 3. Quick Speed Preset Chips (`1x` | `1.25x` | `1.5x` | `2x` | `3x` / `5x`)
                let presets = media_speed_presets(view.speed_max);
                for (idx, &val) in presets.iter().enumerate() {
                    let rp = media_speed_preset_rect(idx as u8, has_sub);
                    let active = (view.speed_rate - val).abs() < 0.03;
                    let hov = hover == MediaPillHit::SpeedPreset(idx as u8);
                    let bg = if active {
                        [10, 132, 255, 210]
                    } else if hov {
                        [255, 255, 255, 34]
                    } else {
                        [255, 255, 255, 14]
                    };
                    fill_rrect(dst, cw, ch, rp[0], rp[1], rp[2], rp[3], 7.0, bg);
                    let lbl = format_speed_short(val);
                    let (lw, _) = text.measure(text.font_small_10, &lbl);
                    text.draw(
                        dst,
                        cw,
                        ch,
                        text.font_small_10,
                        &lbl,
                        (rp[0] + (rp[2] - lw as f32) * 0.5).round() as i32,
                        rp[1] as i32 + 4,
                        if active || hov { [255, 255, 255, 255] } else { [214, 226, 244, 225] },
                    );
                }
            }
            MediaDrawerMode::Quality => {
                let y0 = media_drawer_y0(has_sub);
                fill_rrect(dst, cw, ch, 20.0, y0, 298.0, 1.0, 0.5, [255, 255, 255, 24]);

                text.draw(
                    dst,
                    cw,
                    ch,
                    text.font_semi_12,
                    "Video Quality",
                    20,
                    y0 as i32 + 6,
                    [230, 238, 252, 240],
                );
                if !view.bridge_connected {
                    let rbr = media_quality_bridge_rect(has_sub);
                    let hov = hover == MediaPillHit::SetupBridge;
                    fill_rrect(
                        dst,
                        cw,
                        ch,
                        rbr[0],
                        rbr[1],
                        rbr[2],
                        rbr[3],
                        6.5,
                        if hov { [34, 154, 255, 230] } else { [10, 132, 255, 170] },
                    );
                    let lbl = "Setup Bridge";
                    let (lw, _) = text.measure(text.font_small_10, lbl);
                    text.draw(
                        dst,
                        cw,
                        ch,
                        text.font_small_10,
                        lbl,
                        (rbr[0] + (rbr[2] - lw as f32) * 0.5).round() as i32,
                        rbr[1] as i32 + 3,
                        [255, 255, 255, 248],
                    );
                } else if view.quality_switching {
                    let cur = "Switching...";
                    let (cw_t, _) = text.measure(text.font_small_10, cur);
                    text.draw(
                        dst,
                        cw,
                        ch,
                        text.font_small_10,
                        cur,
                        (318 - cw_t).max(160),
                        y0 as i32 + 8,
                        [172, 184, 204, 195],
                    );
                } else {
                    let nice_active = crate::media_bridge::quality_option_display(
                        view.quality_raw,
                        Some(view.quality_label),
                    );
                    let cur = format!("Active: {nice_active}");
                    let (cw_t, _) = text.measure(text.font_small_10, &cur);
                    text.draw(
                        dst,
                        cw,
                        ch,
                        text.font_small_10,
                        &cur,
                        (318 - cw_t).max(160),
                        y0 as i32 + 8,
                        [128, 204, 255, 245],
                    );
                }

                let defaults = media_default_quality_tokens();
                let count = if view.bridge_connected && !view.quality_options.is_empty() {
                    view.quality_options.len().min(6)
                } else {
                    6
                };
                for idx in 0..count as u8 {
                    let tok = view
                        .quality_options
                        .get(idx as usize)
                        .map(String::as_str)
                        .unwrap_or(defaults[idx as usize]);
                    let exact = view.quality_option_labels.get(idx as usize).map(String::as_str);
                    let lbl = crate::media_bridge::quality_option_display(tok, exact);
                    let rq = media_quality_opt_rect(idx, has_sub);
                    let active = view.bridge_connected
                        && (view.quality_raw == tok
                            || (view.quality_raw.is_empty() && tok == "auto"));
                    let hov = !view.quality_switching && hover == MediaPillHit::QualityOption(idx);
                    let bg = if view.quality_switching {
                        if active {
                            [120, 134, 156, 95]
                        } else {
                            [255, 255, 255, 10]
                        }
                    } else if active {
                        [10, 132, 255, 210]
                    } else if hov {
                        [255, 255, 255, 34]
                    } else {
                        [255, 255, 255, 14]
                    };
                    fill_rrect(dst, cw, ch, rq[0], rq[1], rq[2], rq[3], 7.0, bg);
                    let (lw, _) = text.measure(text.font_small_10, &lbl);
                    text.draw(
                        dst,
                        cw,
                        ch,
                        text.font_small_10,
                        &lbl,
                        (rq[0] + (rq[2] - lw as f32) * 0.5).round() as i32,
                        rq[1] as i32 + 5,
                        if view.quality_switching {
                            [158, 170, 192, 150]
                        } else if active || hov {
                            [255, 255, 255, 255]
                        } else if view.bridge_connected {
                            [218, 230, 248, 230]
                        } else {
                            [164, 178, 200, 175]
                        },
                    );
                }
            }
            MediaDrawerMode::Settings => {
                let y0 = media_drawer_y0(has_sub);
                fill_rrect(dst, cw, ch, 20.0, y0, 298.0, 1.0, 0.5, [255, 255, 255, 24]);

                // 1. Lyrics Mode (`Off` | `Auto` | `Always`)
                text.draw(
                    dst,
                    cw,
                    ch,
                    text.font_reg_11,
                    "Live Synced Lyrics",
                    20,
                    y0 as i32 + 13,
                    [230, 238, 252, 235],
                );
                for (idx, lbl) in ["Off", "Auto", "Always"].iter().enumerate() {
                    let rs = media_lyrics_seg_rect(idx as u8, has_sub);
                    let active = view.lyrics_mode == idx as u8;
                    let hov = hover == MediaPillHit::LyricsMode(idx as u8);
                    let bg = if active {
                        [10, 132, 255, 205]
                    } else if hov {
                        [255, 255, 255, 32]
                    } else {
                        [255, 255, 255, 14]
                    };
                    fill_rrect(dst, cw, ch, rs[0], rs[1], rs[2], rs[3], 6.5, bg);
                    let (lw, _) = text.measure(text.font_small_10, lbl);
                    text.draw(
                        dst,
                        cw,
                        ch,
                        text.font_small_10,
                        lbl,
                        (rs[0] + (rs[2] - lw as f32) * 0.5).round() as i32,
                        rs[1] as i32 + 4,
                        if active || hov { [255, 255, 255, 255] } else { [200, 214, 236, 220] },
                    );
                }

                // 2. Toggle Preferences Rows
                let pref_rows = [
                    ("Auto PiP on Minimize", view.auto_pip, MediaPillHit::ToggleAutoPip),
                    ("Ambient Album Glow", view.ambient_glow, MediaPillHit::ToggleAmbientGlow),
                    ("Click Pill Opens Source", view.click_focus, MediaPillHit::ToggleClickFocus),
                    ("Always Show Media Pill", view.always_show, MediaPillHit::ToggleAlwaysShow),
                ];
                for (row_idx, (label, is_on, hit_id)) in pref_rows.iter().enumerate() {
                    let rt = media_pref_toggle_rect(row_idx as u8, has_sub);
                    text.draw(
                        dst,
                        cw,
                        ch,
                        text.font_reg_11,
                        label,
                        20,
                        rt[1] as i32 + 3,
                        [224, 234, 248, 230],
                    );
                    let hov = hover == *hit_id;
                    let bg = if *is_on {
                        if hov { [36, 156, 255, 240] } else { [10, 132, 255, 205] }
                    } else if hov {
                        [255, 255, 255, 34]
                    } else {
                        [255, 255, 255, 16]
                    };
                    fill_rrect(dst, cw, ch, rt[0], rt[1], rt[2], rt[3], 10.5, bg);
                    let lbl = if *is_on { "On" } else { "Off" };
                    let (lw, _) = text.measure(text.font_small_10, lbl);
                    text.draw(
                        dst,
                        cw,
                        ch,
                        text.font_small_10,
                        lbl,
                        (rt[0] + (rt[2] - lw as f32) * 0.5).round() as i32,
                        rt[1] as i32 + 4,
                        if *is_on { [255, 255, 255, 255] } else { [196, 210, 232, 215] },
                    );
                }

                // 3. Browser Bridge Connection Status + 1-Click Extension Setup
                let rbr = media_bridge_setup_rect(has_sub);
                let dot_col = if view.bridge_connected {
                    [56, 224, 132, 255]
                } else {
                    [160, 176, 204, 170]
                };
                fill_rrect(dst, cw, ch, 21.0, rbr[1] + 7.5, 7.0, 7.0, 3.5, dot_col);
                let br_txt = if view.bridge_connected {
                    "Browser Bridge Connected"
                } else {
                    "Browser Bridge (PiP/CC/HD/5x)"
                };
                text.draw_clipped(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    br_txt,
                    33,
                    rbr[1] as i32 + 4,
                    186,
                    if view.bridge_connected { [164, 242, 198, 240] } else { [186, 200, 222, 210] },
                );
                let br_hov = hover == MediaPillHit::SetupBridge;
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    rbr[0],
                    rbr[1],
                    rbr[2],
                    rbr[3],
                    7.0,
                    if br_hov {
                        [34, 154, 255, 225]
                    } else if view.bridge_connected {
                        [255, 255, 255, 16]
                    } else {
                        [10, 132, 255, 165]
                    },
                );
                let btn_lbl = if view.bridge_connected {
                    "Bridge Folder"
                } else {
                    "Setup Extension"
                };
                let (blw, _) = text.measure(text.font_small_10, btn_lbl);
                text.draw(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    btn_lbl,
                    (rbr[0] + (rbr[2] - blw as f32) * 0.5).round() as i32,
                    rbr[1] as i32 + 4,
                    [255, 255, 255, 245],
                );
            }
        }
    }
}

// ------------------------------------------------------------ Auto-Hide Low-Opacity Corner Clock

/// Logical `(width, height)` for the bottom-right auto-hide corner clock, adapting cleanly to
/// the user's active dock clock format (24h/12h, seconds, weekday, year, date style).
pub fn corner_clock_size(fmt: ClockFormat) -> (i32, i32) {
    let w = (clock_w_for_format(fmt).round() as i32 + 18).clamp(96, 140);
    (w, 42)
}

/// Renders the subtle, click-through bottom-right Corner Clock shown ONLY while the dock is auto-hidden.
/// Uses a dual-contrast frosted obsidian pill (dark core + light glass hairline + crisp 1px text shadow)
/// so even at low layered opacity (~58%) it remains effortlessly legible on pure white, pure black,
/// or colorful wallpapers.
pub unsafe fn render_corner_clock(
    dst: &mut [u8],
    lw: i32,
    lh: i32,
    time_str: &str,
    date_str: &str,
    focus_mmss: Option<&str>,
    dnd_on: bool,
    text: &TextPainter,
) {
    dst.fill(0);

    let wf = lw as f32;
    let hf = lh as f32;
    let px = 2.0f32;
    let py = 2.0f32;
    let pw = (wf - 4.0).max(20.0);
    let ph = (hf - 4.0).max(20.0);
    let r = 11.0f32;

    // 1. Soft dark outer halo (ensures visible contour against bright white windows)
    fill_rrect(
        dst,
        lw,
        lh,
        px - 1.0,
        py - 0.5,
        pw + 2.0,
        ph + 2.0,
        r + 1.0,
        [0, 0, 0, 74],
    );
    // 2. Subtle bright glass rim (ensures visible contour against pitch-black windows)
    fill_rrect(dst, lw, lh, px, py, pw, ph, r, [255, 255, 255, 62]);
    // 3. Translucent frosted obsidian core
    fill_rrect(
        dst,
        lw,
        lh,
        px + 0.85,
        py + 0.85,
        pw - 1.7,
        ph - 1.7,
        r - 0.85,
        [10, 14, 22, 186],
    );
    // 4. Whisper-soft top specular highlight lip
    fill_rrect(
        dst,
        lw,
        lh,
        px + 10.0,
        py + 1.0,
        (pw - 20.0).max(8.0),
        1.1,
        0.55,
        [255, 255, 255, 34],
    );

    let cx = wf * 0.5;
    let time_y = (py as i32) + 4;
    let date_y = (py as i32) + 20;

    // 1px dark drop shadow behind both lines for universal legibility at low opacity
    text.draw_centered(dst, lw, lh, text.font_semi_12, time_str, cx + 0.8, time_y + 1, [0, 0, 0, 220]);
    text.draw_centered(dst, lw, lh, text.font_semi_12, time_str, cx, time_y, [250, 252, 255, 255]);

    if let Some(f_mmss) = focus_mmss {
        let mut focus_lbl = String::with_capacity(14);
        let _ = write!(&mut focus_lbl, "Focus {f_mmss}");
        text.draw_centered(dst, lw, lh, text.font_small_10, &focus_lbl, cx + 0.8, date_y + 1, [0, 0, 0, 220]);
        text.draw_centered(dst, lw, lh, text.font_small_10, &focus_lbl, cx, date_y, [130, 216, 255, 250]);
    } else {
        text.draw_centered(dst, lw, lh, text.font_small_10, date_str, cx + 0.8, date_y + 1, [0, 0, 0, 220]);
        text.draw_centered(dst, lw, lh, text.font_small_10, date_str, cx, date_y, [228, 236, 248, 235]);
    }

    if dnd_on {
        fill_rrect(
            dst,
            lw,
            lh,
            px + pw - 8.5,
            py + 5.0,
            4.2,
            4.2,
            2.1,
            [184, 142, 255, 245],
        );
    }
}

// ============================================================================
// Centered Liquid-Glass System Health & Smart Optimizer Popup
// ============================================================================

pub const OPT_W: i32 = 408;
pub const OPT_H: i32 = 516;
const OPT_PAD: i32 = 12;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OptPage {
    Main,
    Settings,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OptHit {
    None,
    TaskMgrBtn,
    SettingsBtn,
    CloseBtn,
    BackBtn,
    PowerMode(PowerMode),
    SortRam,
    SortCpu,
    AppEco(usize),
    AppTrim(usize),
    AppClose(usize),
    ConfirmOptimize,
    RestoreEco,
    ToggleEco,
    ToggleTimer,
    ToggleTrim,
    ToggleAutoRestore,
    ToggleAutoEcoBat,
    ToggleAutoBoostFs,
    ToggleCleanTemp,
    SettingsDone,
}

fn opt_in_r(x: i32, y: i32, r: [f32; 4]) -> bool {
    let fx = x as f32;
    let fy = y as f32;
    fx >= r[0] && fx <= r[0] + r[2] && fy >= r[1] && fy <= r[1] + r[3]
}

fn opt_taskmgr_rect() -> [f32; 4] {
    [250.0, 24.0, 66.0, 24.0]
}
fn opt_settings_rect() -> [f32; 4] {
    [322.0, 24.0, 28.0, 24.0]
}
fn opt_close_rect() -> [f32; 4] {
    [356.0, 24.0, 26.0, 24.0]
}
fn opt_back_rect() -> [f32; 4] {
    [24.0, 24.0, 28.0, 24.0]
}
fn opt_power_mode_rect(idx: usize) -> [f32; 4] {
    [34.0 + (idx as f32) * 116.0, 132.0, 108.0, 28.0]
}
fn opt_sort_ram_rect() -> [f32; 4] {
    [310.0, 187.0, 32.0, 18.0]
}
fn opt_sort_cpu_rect() -> [f32; 4] {
    [346.0, 187.0, 32.0, 18.0]
}
fn opt_app_eco_rect(i: usize) -> [f32; 4] {
    [276.0, 214.0 + (i as f32) * 29.0, 34.0, 21.0]
}
fn opt_app_trim_rect(i: usize) -> [f32; 4] {
    [314.0, 214.0 + (i as f32) * 29.0, 36.0, 21.0]
}
fn opt_app_close_rect(i: usize) -> [f32; 4] {
    [354.0, 214.0 + (i as f32) * 29.0, 22.0, 21.0]
}
fn opt_confirm_rect() -> [f32; 4] {
    [24.0, 444.0, 226.0, 32.0]
}
fn opt_restore_rect() -> [f32; 4] {
    [258.0, 444.0, 126.0, 32.0]
}
fn opt_setting_row_rect(i: usize) -> [f32; 4] {
    [24.0, 62.0 + (i as f32) * 53.0, 360.0, 48.0]
}
fn opt_settings_done_rect() -> [f32; 4] {
    [24.0, 460.0, 360.0, 32.0]
}

pub fn optimizer_popup_hit_test(
    x: i32,
    y: i32,
    page: OptPage,
    top_apps: &[TopAppEntry],
) -> OptHit {
    if opt_in_r(x, y, opt_close_rect()) {
        return OptHit::CloseBtn;
    }
    match page {
        OptPage::Main => {
            if opt_in_r(x, y, opt_taskmgr_rect()) {
                return OptHit::TaskMgrBtn;
            }
            if opt_in_r(x, y, opt_settings_rect()) {
                return OptHit::SettingsBtn;
            }
            for (i, m) in [PowerMode::Efficiency, PowerMode::Balanced, PowerMode::Performance]
                .iter()
                .enumerate()
            {
                if opt_in_r(x, y, opt_power_mode_rect(i)) {
                    return OptHit::PowerMode(*m);
                }
            }
            if opt_in_r(x, y, opt_sort_ram_rect()) {
                return OptHit::SortRam;
            }
            if opt_in_r(x, y, opt_sort_cpu_rect()) {
                return OptHit::SortCpu;
            }
            for (i, app) in top_apps.iter().take(5).enumerate() {
                let controllable = !app.is_system && !app.is_foreground && !app.is_audio;
                if controllable {
                    if opt_in_r(x, y, opt_app_eco_rect(i)) {
                        return OptHit::AppEco(i);
                    }
                    if opt_in_r(x, y, opt_app_trim_rect(i)) {
                        return OptHit::AppTrim(i);
                    }
                    if opt_in_r(x, y, opt_app_close_rect(i)) {
                        return OptHit::AppClose(i);
                    }
                }
            }
            if opt_in_r(x, y, opt_confirm_rect()) {
                return OptHit::ConfirmOptimize;
            }
            if opt_in_r(x, y, opt_restore_rect()) {
                return OptHit::RestoreEco;
            }
            OptHit::None
        }
        OptPage::Settings => {
            if opt_in_r(x, y, opt_back_rect()) {
                return OptHit::BackBtn;
            }
            let hits = [
                OptHit::ToggleEco,
                OptHit::ToggleTimer,
                OptHit::ToggleTrim,
                OptHit::ToggleAutoRestore,
                OptHit::ToggleAutoEcoBat,
                OptHit::ToggleAutoBoostFs,
                OptHit::ToggleCleanTemp,
            ];
            for (i, h) in hits.iter().enumerate() {
                if opt_in_r(x, y, opt_setting_row_rect(i)) {
                    return *h;
                }
            }
            if opt_in_r(x, y, opt_settings_done_rect()) {
                return OptHit::SettingsDone;
            }
            OptHit::None
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn render_optimizer_popup(
    dst: &mut [u8],
    page: OptPage,
    cpu_pct: u32,
    mem: &MemHealth,
    net: &NetSpeedSample,
    power_actual: PowerMode,
    power_effective: PowerMode,
    energy_saver: bool,
    sort_by: OptSortBy,
    top_apps: &[TopAppEntry],
    throttled_apps: usize,
    opts: &OptimizeOptions,
    auto_restore: bool,
    auto_eco_battery: bool,
    auto_boost_fullscreen: bool,
    status_msg: &str,
    status_is_result: bool,
    hover: OptHit,
    text: &TextPainter,
) {
    let cw = OPT_W;
    let ch = OPT_H;
    let px = OPT_PAD as f32;
    let py = OPT_PAD as f32;
    let pw = (cw - OPT_PAD * 2) as f32;
    let ph = (ch - OPT_PAD * 2) as f32;

    blit_cached_liquid_glass_panel(&POPUP_GLASS_CACHE, dst, cw, ch, px, py, pw, ph, 20.0, 0.94);

    // Close `x` button (always top-right)
    let cr = opt_close_rect();
    let c_hov = hover == OptHit::CloseBtn;
    fill_rrect(
        dst,
        cw,
        ch,
        cr[0],
        cr[1],
        cr[2],
        cr[3],
        8.0,
        if c_hov { [255, 69, 58, 120] } else { [255, 255, 255, 16] },
    );
    let ccx = cr[0] + cr[2] * 0.5;
    let ccy = cr[1] + cr[3] * 0.5;
    let xcol = if c_hov { [255, 232, 230, 255] } else { [204, 212, 228, 215] };
    draw_segment(dst, cw, ch, ccx - 3.6, ccy - 3.6, ccx + 3.6, ccy + 3.6, 0.9, xcol);
    draw_segment(dst, cw, ch, ccx + 3.6, ccy - 3.6, ccx - 3.6, ccy + 3.6, 0.9, xcol);

    match page {
        OptPage::Main => {
            // Header
            fill_rrect(dst, cw, ch, 24.0, 26.0, 20.0, 20.0, 6.0, [48, 209, 88, 42]);
            draw_bolt_icon(dst, cw, ch, 34.0, 36.0, [96, 238, 142, 255]);
            text.draw(
                dst,
                cw,
                ch,
                text.font_bold_13,
                "System Health & Optimizer",
                50,
                26,
                [248, 250, 255, 255],
            );

            // `Task Mgr` button
            let tmr = opt_taskmgr_rect();
            let tm_hov = hover == OptHit::TaskMgrBtn;
            fill_rrect(
                dst,
                cw,
                ch,
                tmr[0],
                tmr[1],
                tmr[2],
                tmr[3],
                8.0,
                if tm_hov { [255, 255, 255, 34] } else { [255, 255, 255, 16] },
            );
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_small_10,
                "Task Mgr",
                tmr[0] + tmr[2] * 0.5,
                tmr[1] as i32 + 5,
                if tm_hov { [255, 255, 255, 255] } else { [214, 222, 238, 225] },
            );

            // Settings gear button
            let sr = opt_settings_rect();
            let s_hov = hover == OptHit::SettingsBtn;
            fill_rrect(
                dst,
                cw,
                ch,
                sr[0],
                sr[1],
                sr[2],
                sr[3],
                8.0,
                if s_hov { [255, 255, 255, 34] } else { [255, 255, 255, 16] },
            );
            draw_gear_icon(
                dst,
                cw,
                ch,
                sr[0] + sr[2] * 0.5,
                sr[1] + sr[3] * 0.5,
                if s_hov { [250, 252, 255, 255] } else { [204, 214, 232, 220] },
            );

            // 1. Live Resource & Power Mode Card (`y = 58..172`)
            fill_rrect(dst, cw, ch, 24.0, 58.0, 360.0, 114.0, 14.0, [255, 255, 255, 14]);
            fill_rrect(dst, cw, ch, 34.0, 58.0, 340.0, 1.0, 0.5, [255, 255, 255, 32]);

            // CPU / RAM / Commit bars (`y = 66..98`)
            let cpu_lbl = format!("CPU {cpu_pct}%");
            let ram_lbl = format!("RAM {:.1}/{:.0}G ({}%)", mem.phys_used_gb, mem.phys_total_gb, mem.phys_pct);
            let com_lbl = format!("Commit {:.1}/{:.0}G", mem.commit_used_gb, mem.commit_limit_gb);
            let stats = [
                (34.0f32, 86.0f32, cpu_lbl, cpu_pct as f32 / 100.0, status_color(cpu_pct)),
                (130.0, 122.0, ram_lbl, mem.phys_pct as f32 / 100.0, status_color(mem.phys_pct)),
                (262.0, 112.0, com_lbl, mem.commit_pct as f32 / 100.0, status_color(mem.commit_pct)),
            ];
            for (sx, sw, lbl, frac, col) in stats {
                text.draw_clipped(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    &lbl,
                    sx as i32,
                    68,
                    sw as i32,
                    [236, 242, 252, 240],
                );
                fill_rrect(dst, cw, ch, sx, 87.0, sw, 5.0, 2.5, [255, 255, 255, 20]);
                let fw = (sw * frac.clamp(0.03, 1.0)).max(5.0);
                fill_rrect(dst, cw, ch, sx, 87.0, fw, 5.0, 2.5, col);
            }

            // Divider
            fill_rrect(dst, cw, ch, 34.0, 102.0, 340.0, 1.0, 0.5, [255, 255, 255, 18]);

            // Power Mode Header + 3-way segmented pill (`y = 110..162`)
            text.draw(
                dst,
                cw,
                ch,
                text.font_small_10,
                "Windows Power Mode",
                34,
                111,
                [188, 198, 218, 210],
            );
            if energy_saver && power_effective == PowerMode::Efficiency && power_actual != PowerMode::Efficiency {
                text.draw(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    "Energy Saver active",
                    268,
                    111,
                    [255, 204, 86, 225],
                );
            } else {
                let p_hint = format!("Active: {}", power_effective.label());
                let (pw_h, _) = text.measure(text.font_small_10, &p_hint);
                text.draw(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    &p_hint,
                    (374 - pw_h).max(200),
                    111,
                    [154, 210, 255, 215],
                );
            }

            let power_modes: [(PowerMode, [u8; 4]); 3] = [
                (PowerMode::Efficiency, [46, 168, 118, 185]),
                (PowerMode::Balanced, [10, 132, 255, 195]),
                (PowerMode::Performance, [232, 136, 36, 195]),
            ];
            for (i, (mode, col_on)) in power_modes.iter().enumerate() {
                let pr = opt_power_mode_rect(i);
                let active = power_actual == *mode;
                let hov = hover == OptHit::PowerMode(*mode);
                let bg = if active {
                    if hov {
                        [col_on[0].saturating_add(16), col_on[1].saturating_add(16), col_on[2].saturating_add(16), 235]
                    } else {
                        *col_on
                    }
                } else if hov {
                    [255, 255, 255, 32]
                } else {
                    [255, 255, 255, 14]
                };
                fill_rrect(dst, cw, ch, pr[0], pr[1], pr[2], pr[3], 9.0, bg);
                text.draw_centered(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    mode.label(),
                    pr[0] + pr[2] * 0.5,
                    pr[1] as i32 + 7,
                    if active || hov {
                        [255, 255, 255, 255]
                    } else {
                        [204, 214, 232, 220]
                    },
                );
            }

            // 2. Top 5 Resource Apps Card (`y = 180..366`)
            fill_rrect(dst, cw, ch, 24.0, 180.0, 360.0, 186.0, 14.0, [255, 255, 255, 14]);
            fill_rrect(dst, cw, ch, 34.0, 180.0, 340.0, 1.0, 0.5, [255, 255, 255, 32]);
            text.draw(
                dst,
                cw,
                ch,
                text.font_semi_12,
                "Top 5 Resource Apps",
                34,
                188,
                [242, 246, 255, 245],
            );

            let net_txt = format!(
                "Net ↓{} ↑{}",
                NetSpeedSample::fmt_rate(net.rx_bytes_per_sec),
                NetSpeedSample::fmt_rate(net.tx_bytes_per_sec)
            );
            text.draw_clipped(
                dst,
                cw,
                ch,
                text.font_small_10,
                &net_txt,
                174,
                189,
                130,
                [142, 218, 240, 215],
            );

            for (hit_k, r, lbl, active) in [
                (OptHit::SortRam, opt_sort_ram_rect(), "RAM", sort_by == OptSortBy::Ram),
                (OptHit::SortCpu, opt_sort_cpu_rect(), "CPU", sort_by == OptSortBy::Cpu),
            ] {
                let hov = hover == hit_k;
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    r[0],
                    r[1],
                    r[2],
                    r[3],
                    6.0,
                    if active {
                        [10, 132, 255, 165]
                    } else if hov {
                        [255, 255, 255, 32]
                    } else {
                        [255, 255, 255, 14]
                    },
                );
                text.draw_centered(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    lbl,
                    r[0] + r[2] * 0.5,
                    r[1] as i32 + 2,
                    if active || hov { [255, 255, 255, 255] } else { [186, 198, 220, 200] },
                );
            }

            for (i, app) in top_apps.iter().take(5).enumerate() {
                let ry = 212.0 + (i as f32) * 29.0;
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    32.0,
                    ry,
                    344.0,
                    25.0,
                    7.0,
                    if app.is_eco {
                        [48, 209, 88, 24]
                    } else {
                        [255, 255, 255, 10]
                    },
                );
                let title = if app.proc_count > 1 {
                    format!("{} ({})", app.name, app.proc_count)
                } else {
                    app.name.clone()
                };
                text.draw_clipped(
                    dst,
                    cw,
                    ch,
                    text.font_reg_11,
                    &title,
                    40,
                    ry as i32 + 5,
                    142,
                    [238, 244, 255, 242],
                );
                let usage_lbl = if app.private_mb >= 1024.0 {
                    format!("{:.1}G · {:.0}%", app.private_mb / 1024.0, app.cpu_pct)
                } else {
                    format!("{:.0}M · {:.0}%", app.private_mb, app.cpu_pct)
                };
                text.draw_clipped(
                    dst,
                    cw,
                    ch,
                    text.font_small_10,
                    &usage_lbl,
                    186,
                    ry as i32 + 6,
                    86,
                    [172, 192, 224, 225],
                );

                if app.is_system || app.is_foreground || app.is_audio {
                    let (badge, bbg, bfg) = if app.is_foreground {
                        ("Active", [10, 132, 255, 68], [156, 218, 255, 255])
                    } else if app.is_audio {
                        ("Audio", [164, 104, 255, 72], [218, 186, 255, 255])
                    } else {
                        ("System", [255, 255, 255, 18], [174, 184, 204, 210])
                    };
                    fill_rrect(dst, cw, ch, 314.0, ry + 3.0, 56.0, 19.0, 6.0, bbg);
                    text.draw_centered(dst, cw, ch, text.font_small_10, badge, 342.0, ry as i32 + 5, bfg);
                } else {
                    // Eco button
                    let re = opt_app_eco_rect(i);
                    let e_hov = hover == OptHit::AppEco(i);
                    fill_rrect(
                        dst,
                        cw,
                        ch,
                        re[0],
                        re[1],
                        re[2],
                        re[3],
                        6.0,
                        if app.is_eco {
                            if e_hov { [58, 222, 108, 220] } else { [42, 188, 86, 175] }
                        } else if e_hov {
                            [48, 209, 88, 92]
                        } else {
                            [255, 255, 255, 16]
                        },
                    );
                    text.draw_centered(
                        dst,
                        cw,
                        ch,
                        text.font_small_10,
                        "Eco",
                        re[0] + re[2] * 0.5,
                        re[1] as i32 + 4,
                        if app.is_eco || e_hov { [255, 255, 255, 255] } else { [198, 212, 232, 225] },
                    );

                    // Trim button
                    let rt = opt_app_trim_rect(i);
                    let t_hov = hover == OptHit::AppTrim(i);
                    fill_rrect(
                        dst,
                        cw,
                        ch,
                        rt[0],
                        rt[1],
                        rt[2],
                        rt[3],
                        6.0,
                        if t_hov { [10, 132, 255, 130] } else { [255, 255, 255, 16] },
                    );
                    text.draw_centered(
                        dst,
                        cw,
                        ch,
                        text.font_small_10,
                        "Trim",
                        rt[0] + rt[2] * 0.5,
                        rt[1] as i32 + 4,
                        if t_hov { [255, 255, 255, 255] } else { [198, 212, 232, 225] },
                    );

                    // Graceful Close `x`
                    let rx = opt_app_close_rect(i);
                    let x_hov = hover == OptHit::AppClose(i);
                    fill_rrect(
                        dst,
                        cw,
                        ch,
                        rx[0],
                        rx[1],
                        rx[2],
                        rx[3],
                        6.0,
                        if x_hov { [255, 69, 58, 120] } else { [255, 255, 255, 14] },
                    );
                    let rcx = rx[0] + rx[2] * 0.5;
                    let rcy = rx[1] + rx[3] * 0.5;
                    let xc = if x_hov { [255, 230, 228, 255] } else { [186, 198, 218, 185] };
                    draw_segment(dst, cw, ch, rcx - 2.8, rcy - 2.8, rcx + 2.8, rcy + 2.8, 0.8, xc);
                    draw_segment(dst, cw, ch, rcx + 2.8, rcy - 2.8, rcx - 2.8, rcy + 2.8, 0.8, xc);
                }
            }

            // 3. Small-Letter Disclaimer Box (`y = 374..434`)
            fill_rrect(dst, cw, ch, 24.0, 374.0, 360.0, 62.0, 12.0, [255, 255, 255, 10]);
            fill_rrect(dst, cw, ch, 32.0, 374.0, 344.0, 1.0, 0.5, [255, 255, 255, 24]);
            text.draw(
                dst,
                cw,
                ch,
                text.font_small_10,
                "Before you run — what Confirm & Optimize does (safe & reversible):",
                34,
                381,
                [214, 224, 242, 228],
            );
            let line2 = if opts.clean_temp {
                "• Eco Mode (E-cores) + idle RAM trim + cleans >24h %TEMP%."
            } else {
                "• Moves idle background apps to Eco Mode (E-cores) & trims cold RAM."
            };
            text.draw_clipped(dst, cw, ch, text.font_small_10, line2, 34, 397, 342, [172, 184, 206, 200]);
            text.draw_clipped(
                dst,
                cw,
                ch,
                text.font_small_10,
                "• Active app, audio & OS stay safe; never closes apps, auto-restores.",
                34,
                413,
                342,
                [172, 184, 206, 200],
            );

            // 4. Confirmation Action Row (`y = 444..476`) + Status Footer (`y = 484`)
            let cfr = opt_confirm_rect();
            let cf_hov = hover == OptHit::ConfirmOptimize;
            fill_rrect(
                dst,
                cw,
                ch,
                cfr[0],
                cfr[1],
                cfr[2],
                cfr[3],
                10.0,
                if cf_hov { [32, 152, 255, 245] } else { [10, 132, 255, 215] },
            );
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_semi_12,
                "Confirm & Optimize",
                cfr[0] + cfr[2] * 0.5,
                cfr[1] as i32 + 8,
                [255, 255, 255, 255],
            );

            let rsr = opt_restore_rect();
            let rs_hov = hover == OptHit::RestoreEco;
            let has_eco = throttled_apps > 0;
            fill_rrect(
                dst,
                cw,
                ch,
                rsr[0],
                rsr[1],
                rsr[2],
                rsr[3],
                10.0,
                if has_eco {
                    if rs_hov { [52, 214, 102, 185] } else { [42, 178, 86, 135] }
                } else if rs_hov {
                    [255, 255, 255, 26]
                } else {
                    [255, 255, 255, 14]
                },
            );
            let rs_lbl = if has_eco {
                format!("Restore Eco ({throttled_apps})")
            } else {
                "Restore Eco".to_string()
            };
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_small_10,
                &rs_lbl,
                rsr[0] + rsr[2] * 0.5,
                rsr[1] as i32 + 9,
                if has_eco { [248, 255, 250, 255] } else { [168, 178, 198, 165] },
            );

            let footer = if status_msg.is_empty() {
                "Standard user · Zero UAC · Press Esc or click outside to close"
            } else {
                status_msg
            };
            text.draw_centered_clipped(
                dst,
                cw,
                ch,
                text.font_small_10,
                footer,
                cw as f32 * 0.5,
                484,
                364,
                if status_is_result {
                    [138, 244, 172, 245]
                } else {
                    [156, 168, 192, 175]
                },
            );
        }
        OptPage::Settings => {
            // Back button + Title
            let br = opt_back_rect();
            let b_hov = hover == OptHit::BackBtn;
            fill_rrect(
                dst,
                cw,
                ch,
                br[0],
                br[1],
                br[2],
                br[3],
                8.0,
                if b_hov { [255, 255, 255, 34] } else { [255, 255, 255, 16] },
            );
            let bcx = br[0] + br[2] * 0.5;
            let bcy = br[1] + br[3] * 0.5;
            draw_segment(dst, cw, ch, bcx + 2.0, bcy - 4.0, bcx - 2.5, bcy, 0.95, [242, 246, 255, 245]);
            draw_segment(dst, cw, ch, bcx - 2.5, bcy, bcx + 2.0, bcy + 4.0, 0.95, [242, 246, 255, 245]);
            text.draw(dst, cw, ch, text.font_bold_13, "Optimizer Settings", 60, 26, [248, 250, 255, 255]);

            let rows = [
                (
                    OptHit::ToggleEco,
                    "Background Eco Mode (E-Cores)",
                    "Schedules idle background apps on efficiency cores",
                    opts.eco_mode,
                ),
                (
                    OptHit::ToggleTimer,
                    "Suppress Background Timer Spam",
                    "Cuts 1ms timer wakeups (respects audio/GPU apps)",
                    opts.timer_throttle,
                ),
                (
                    OptHit::ToggleTrim,
                    "Selective Idle RAM Trim (60s cooldown)",
                    "Compresses cold background heaps; never kills apps",
                    opts.trim_ram,
                ),
                (
                    OptHit::ToggleAutoRestore,
                    "Auto-Restore on Focus",
                    "Restores saved speed the instant you switch back",
                    auto_restore,
                ),
                (
                    OptHit::ToggleAutoEcoBat,
                    "Auto-Eco on Battery (Smart)",
                    "Eco-throttles idle bg apps on battery; restores on AC",
                    auto_eco_battery,
                ),
                (
                    OptHit::ToggleAutoBoostFs,
                    "Auto-Boost in Fullscreen (Smart)",
                    "Eco-throttles idle bg apps in fullscreen games/apps",
                    auto_boost_fullscreen,
                ),
                (
                    OptHit::ToggleCleanTemp,
                    "Clean Old %TEMP% Files (>24h)",
                    "Opt-in disk cleanup; skips active or locked files",
                    opts.clean_temp,
                ),
            ];
            for (i, (hit_k, title, desc, on)) in rows.iter().enumerate() {
                let r = opt_setting_row_rect(i);
                let hov = hover == *hit_k;
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    r[0],
                    r[1],
                    r[2],
                    r[3],
                    11.0,
                    if hov { [255, 255, 255, 24] } else { [255, 255, 255, 14] },
                );
                text.draw(dst, cw, ch, text.font_semi_12, title, r[0] as i32 + 12, r[1] as i32 + 6, [244, 248, 255, 248]);
                text.draw_clipped(dst, cw, ch, text.font_small_10, desc, r[0] as i32 + 12, r[1] as i32 + 25, 286, [172, 184, 206, 205]);
                // Pill switch on right
                let sw_x = r[0] + r[2] - 46.0;
                let sw_y = r[1] + 15.0;
                fill_rrect(
                    dst,
                    cw,
                    ch,
                    sw_x,
                    sw_y,
                    34.0,
                    18.0,
                    9.0,
                    if *on { [10, 132, 255, 235] } else { [255, 255, 255, 34] },
                );
                let kx = if *on { sw_x + 18.0 } else { sw_x + 2.0 };
                fill_rrect(dst, cw, ch, kx, sw_y + 2.0, 14.0, 14.0, 7.0, [255, 255, 255, 250]);
            }

            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_small_10,
                "All optimizations run at standard user privilege · Zero UAC",
                cw as f32 * 0.5,
                439,
                [156, 170, 196, 185],
            );

            let dr = opt_settings_done_rect();
            let d_hov = hover == OptHit::SettingsDone;
            fill_rrect(
                dst,
                cw,
                ch,
                dr[0],
                dr[1],
                dr[2],
                dr[3],
                10.0,
                if d_hov { [32, 152, 255, 245] } else { [10, 132, 255, 205] },
            );
            text.draw_centered(
                dst,
                cw,
                ch,
                text.font_semi_12,
                "Done",
                dr[0] + dr[2] * 0.5,
                dr[1] as i32 + 8,
                [255, 255, 255, 255],
            );
        }
    }
}
