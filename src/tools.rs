//! Pure-Rust on-demand utility tools (`0 B` idle RAM, zero extra crates):
//! 1. Expression Calculator & Unit Converter (math + data/length/mass/temperature conversions).
//! 2. Live Screen Color Picker (Eyedropper) with a zoomed 11x11 pixel magnifier loupe,
//!    instant `#HEX` clipboard copy, and zero-residue teardown on click or Esc.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
    GetDC, ReleaseDC, SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLEARTYPE_QUALITY, DEFAULT_CHARSET,
    DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE, DT_VCENTER, FF_SWISS, FW_BOLD,
    FW_NORMAL, HBITMAP, HDC, OUT_DEFAULT_PRECIS, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetMessageW, GetSystemMetrics, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage,
    RegisterClassW, SetCursor, SetLayeredWindowAttributes, SetTimer, SetWindowPos, ShowWindow,
    TranslateMessage, UpdateLayeredWindow, CS_HREDRAW,
    CS_VREDRAW, HWND_TOPMOST, IDC_CROSS, LWA_ALPHA, MSG, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_NOSIZE, SW_SHOWNOACTIVATE,
    ULW_ALPHA, WM_KEYDOWN, WM_LBUTTONDOWN, WM_RBUTTONDOWN, WM_SETCURSOR, WM_TIMER, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::apps::wide;

// ============================================================================
// 1. Pure-Rust Expression Calculator & Unit Converter
// ============================================================================

/// Evaluates either a unit conversion (e.g. `16gb to mb`, `180cm in ft`, `100f to c`)
/// or an arithmetic expression (`(1850 * 0.12) + 45`, `2^10`, `250 * 15%`).
pub fn eval_calc_input(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(conv) = eval_unit_conversion(trimmed) {
        return Some(conv);
    }
    let val = eval_math_expr(trimmed)?;
    if !val.is_finite() {
        return None;
    }
    Some(format_calc_num(val))
}

fn format_calc_num(v: f64) -> String {
    let clean = if v.abs() < 1e-11 { 0.0 } else { v };
    if clean.abs() >= 1e12 || (clean != 0.0 && clean.abs() < 1e-6) {
        return format!("{clean:.6e}");
    }
    let rounded = (clean * 1_000_000.0).round() / 1_000_000.0;
    if (rounded - rounded.round()).abs() < 1e-9 {
        format!("{}", rounded.round() as i64)
    } else {
        let s = format!("{rounded:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn eval_unit_conversion(s: &str) -> Option<String> {
    let low = s.to_ascii_lowercase();
    let (lhs, rhs) = low
        .split_once(" to ")
        .or_else(|| low.split_once(" in "))
        .or_else(|| low.split_once(" -> "))?;
    let lhs = lhs.trim();
    let to_u = rhs.trim();
    if lhs.is_empty() || to_u.is_empty() {
        return None;
    }
    // Split numeric prefix + source unit (e.g. "180cm" or "180 cm")
    let split_idx = lhs
        .find(|c: char| c.is_ascii_alphabetic())
        .unwrap_or(lhs.len());
    if split_idx == 0 || split_idx == lhs.len() {
        return None;
    }
    let num: f64 = lhs[..split_idx].trim().parse().ok()?;
    let from_u = lhs[split_idx..].trim();

    let (res, out_lbl) = match (from_u, to_u) {
        // Temperature
        ("c" | "°c" | "celsius", "f" | "°f" | "fahrenheit") => (num * 9.0 / 5.0 + 32.0, "°F"),
        ("f" | "°f" | "fahrenheit", "c" | "°c" | "celsius") => ((num - 32.0) * 5.0 / 9.0, "°C"),
        ("c" | "celsius", "k" | "kelvin") => (num + 273.15, "K"),
        ("k" | "kelvin", "c" | "celsius") => (num - 273.15, "°C"),
        // Data (binary 1024-based, matching Windows storage/RAM)
        (a, b) if data_bytes(a).is_some() && data_bytes(b).is_some() => {
            let bytes = num * data_bytes(a)?;
            (bytes / data_bytes(b)?, canonical_unit(b))
        }
        // Length
        (a, b) if length_meters(a).is_some() && length_meters(b).is_some() => {
            let m = num * length_meters(a)?;
            (m / length_meters(b)?, canonical_unit(b))
        }
        // Mass
        (a, b) if mass_grams(a).is_some() && mass_grams(b).is_some() => {
            let g = num * mass_grams(a)?;
            (g / mass_grams(b)?, canonical_unit(b))
        }
        _ => return None,
    };
    Some(format!("{} {}", format_calc_num(res), out_lbl))
}

fn data_bytes(u: &str) -> Option<f64> {
    match u {
        "b" | "byte" | "bytes" => Some(1.0),
        "kb" => Some(1024.0),
        "mb" => Some(1024.0 * 1024.0),
        "gb" => Some(1024.0 * 1024.0 * 1024.0),
        "tb" => Some(1024.0 * 1024.0 * 1024.0 * 1024.0),
        _ => None,
    }
}

fn length_meters(u: &str) -> Option<f64> {
    match u {
        "mm" => Some(0.001),
        "cm" => Some(0.01),
        "m" | "meter" | "meters" => Some(1.0),
        "km" => Some(1000.0),
        "in" | "inch" | "inches" => Some(0.0254),
        "ft" | "foot" | "feet" => Some(0.3048),
        "yd" | "yard" | "yards" => Some(0.9144),
        "mi" | "mile" | "miles" => Some(1609.344),
        _ => None,
    }
}

fn mass_grams(u: &str) -> Option<f64> {
    match u {
        "mg" => Some(0.001),
        "g" | "gram" | "grams" => Some(1.0),
        "kg" => Some(1000.0),
        "oz" => Some(28.349523125),
        "lb" | "lbs" => Some(453.59237),
        _ => None,
    }
}

fn canonical_unit(u: &str) -> &'static str {
    match u {
        "b" | "byte" | "bytes" => "B",
        "kb" => "KB",
        "mb" => "MB",
        "gb" => "GB",
        "tb" => "TB",
        "mm" => "mm",
        "cm" => "cm",
        "m" | "meter" | "meters" => "m",
        "km" => "km",
        "in" | "inch" | "inches" => "in",
        "ft" | "foot" | "feet" => "ft",
        "yd" | "yard" | "yards" => "yd",
        "mi" | "mile" | "miles" => "mi",
        "mg" => "mg",
        "g" | "gram" | "grams" => "g",
        "kg" => "kg",
        "oz" => "oz",
        "lb" | "lbs" => "lb",
        _ => "",
    }
}

struct MathParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> MathParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_add(&mut self) -> Option<f64> {
        let mut lhs = self.parse_mul()?;
        while let Some(op) = self.peek() {
            if op == b'+' || op == b'-' {
                self.pos += 1;
                let rhs = self.parse_mul()?;
                lhs = if op == b'+' { lhs + rhs } else { lhs - rhs };
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn parse_mul(&mut self) -> Option<f64> {
        let mut lhs = self.parse_pow()?;
        while let Some(op) = self.peek() {
            if op == b'*' || op == b'/' {
                self.pos += 1;
                let rhs = self.parse_pow()?;
                if op == b'/' {
                    if rhs.abs() < 1e-15 {
                        return None;
                    }
                    lhs /= rhs;
                } else {
                    lhs *= rhs;
                }
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn parse_pow(&mut self) -> Option<f64> {
        let base = self.parse_unary()?;
        if self.peek() == Some(b'^') {
            self.pos += 1;
            let exp = self.parse_pow()?;
            Some(base.powf(exp))
        } else {
            Some(base)
        }
    }

    fn parse_unary(&mut self) -> Option<f64> {
        match self.peek() {
            Some(b'+') => {
                self.pos += 1;
                self.parse_unary()
            }
            Some(b'-') => {
                self.pos += 1;
                Some(-self.parse_unary()?)
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Option<f64> {
        let mut v = if self.peek() == Some(b'(') {
            self.pos += 1;
            let inner = self.parse_add()?;
            if self.peek() != Some(b')') {
                return None;
            }
            self.pos += 1;
            inner
        } else {
            self.skip_ws();
            let start = self.pos;
            let mut saw_dot = false;
            while self.pos < self.bytes.len() {
                let c = self.bytes[self.pos];
                if c.is_ascii_digit() {
                    self.pos += 1;
                } else if c == b'.' && !saw_dot {
                    saw_dot = true;
                    self.pos += 1;
                } else {
                    break;
                }
            }
            if self.pos == start {
                return None;
            }
            std::str::from_utf8(&self.bytes[start..self.pos])
                .ok()?
                .parse::<f64>()
                .ok()?
        };
        // Postfix `%` (e.g. `250 * 15%` -> `250 * 0.15 = 37.5`)
        while self.peek() == Some(b'%') {
            self.pos += 1;
            v *= 0.01;
        }
        Some(v)
    }
}

fn eval_math_expr(expr: &str) -> Option<f64> {
    let norm = expr
        .replace(['×', 'x', 'X'], "*")
        .replace('÷', "/")
        .replace(['−', '–'], "-")
        .replace(',', "");
    let mut p = MathParser {
        bytes: norm.as_bytes(),
        pos: 0,
    };
    let val = p.parse_add()?;
    p.skip_ws();
    if p.pos == p.bytes.len() {
        Some(val)
    } else {
        None
    }
}

// ============================================================================
// 2. On-Demand Live Screen Color Picker (Eyedropper with Magnifier Loupe)
// ============================================================================

static PICKER_ACTIVE: AtomicBool = AtomicBool::new(false);

const LOUPE_W: i32 = 148;
const LOUPE_H: i32 = 176;
const SAMPLE_N: i32 = 11; // 11x11 pixel grid around cursor
const ZOOM_CELL: i32 = 10; // 11 * 10 = 110px zoomed square
const PICK_TIMER_ID: usize = 1;

struct PickerState {
    loupe_hwnd: HWND,
    notify_hwnd: HWND,
    notify_msg: u32,
    picked_rgb: Option<(u8, u8, u8)>,
    last_pt: POINT,
    cur_rgb: (u8, u8, u8),
    samples: [[u8; 3]; (SAMPLE_N * SAMPLE_N) as usize],
}

std::thread_local! {
    static PICKER_TLS: std::cell::RefCell<Option<PickerState>> = const { std::cell::RefCell::new(None) };
}

/// Launches the on-demand Screen Color Picker (Eyedropper).
/// Left-click picks the pixel under the cursor, copies `#RRGGBB` to clipboard, tears down all
/// temporary windows (`0 B` residue), and posts `notify_msg` (`wparam = 0x00RRGGBB`) to `notify_hwnd`.
pub fn start_color_picker(notify_hwnd: HWND, notify_msg: u32) {
    if PICKER_ACTIVE
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    let notify_raw = notify_hwnd as isize;
    let spawned = std::thread::Builder::new()
        .name("lucent-eyedropper".into())
        .spawn(move || unsafe {
            run_eyedropper_loop(notify_raw as HWND, notify_msg);
            PICKER_ACTIVE.store(false, Ordering::SeqCst);
        });
    if spawned.is_err() {
        PICKER_ACTIVE.store(false, Ordering::SeqCst);
    }
}

unsafe fn sample_around_cursor(pt: POINT, out: &mut [[u8; 3]; (SAMPLE_N * SAMPLE_N) as usize]) -> (u8, u8, u8) {
    let scr_dc = GetDC(null_mut());
    if scr_dc.is_null() {
        return (0, 0, 0);
    }
    let mem_dc = CreateCompatibleDC(scr_dc);
    let mut rgb = (0u8, 0u8, 0u8);
    if !mem_dc.is_null() {
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = SAMPLE_N;
        bmi.bmiHeader.biHeight = -SAMPLE_N;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;
        let mut bits: *mut c_void = null_mut();
        let hbmp: HBITMAP =
            CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if !hbmp.is_null() && !bits.is_null() {
            let old = SelectObject(mem_dc, hbmp as _);
            let half = SAMPLE_N / 2;
            let _ = BitBlt(
                mem_dc,
                0,
                0,
                SAMPLE_N,
                SAMPLE_N,
                scr_dc,
                pt.x - half,
                pt.y - half,
                SRCCOPY,
            );
            let px = std::slice::from_raw_parts(bits as *const u8, (SAMPLE_N * SAMPLE_N * 4) as usize);
            for i in 0..(SAMPLE_N * SAMPLE_N) as usize {
                let b = px[i * 4];
                let g = px[i * 4 + 1];
                let r = px[i * 4 + 2];
                out[i] = [r, g, b];
            }
            let center = out[((half * SAMPLE_N + half) as usize).min(out.len() - 1)];
            rgb = (center[0], center[1], center[2]);
            SelectObject(mem_dc, old);
            DeleteObject(hbmp as _);
        }
        DeleteDC(mem_dc);
    }
    ReleaseDC(null_mut(), scr_dc);
    rgb
}

unsafe fn render_and_push_loupe(st: &PickerState, pt: POINT) {
    let scr_dc = GetDC(null_mut());
    if scr_dc.is_null() {
        return;
    }
    let mem_dc = CreateCompatibleDC(scr_dc);
    if mem_dc.is_null() {
        ReleaseDC(null_mut(), scr_dc);
        return;
    }

    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = LOUPE_W;
    bmi.bmiHeader.biHeight = -LOUPE_H;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;
    let mut bits: *mut c_void = null_mut();
    let hbmp = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if !hbmp.is_null() && !bits.is_null() {
        let old_bmp = SelectObject(mem_dc, hbmp as _);
        let dst = std::slice::from_raw_parts_mut(bits as *mut u8, (LOUPE_W * LOUPE_H * 4) as usize);
        dst.fill(0);

        let set_px = |buf: &mut [u8], x: i32, y: i32, r: u8, g: u8, b: u8, a: u8| {
            if x >= 0 && y >= 0 && x < LOUPE_W && y < LOUPE_H {
                let i = ((y * LOUPE_W + x) * 4) as usize;
                let af = a as u32;
                buf[i] = ((b as u32 * af + 127) / 255) as u8;
                buf[i + 1] = ((g as u32 * af + 127) / 255) as u8;
                buf[i + 2] = ((r as u32 * af + 127) / 255) as u8;
                buf[i + 3] = a;
            }
        };

        // 1. Rounded dark Liquid-Glass card (`140x168` centered inside `148x176`)
        let pad = 4;
        let rad = 14.0f32;
        let x0 = pad as f32;
        let y0 = pad as f32;
        let x1 = (LOUPE_W - pad) as f32;
        let y1 = (LOUPE_H - pad) as f32;
        for y in 0..LOUPE_H {
            for x in 0..LOUPE_W {
                let fx = x as f32 + 0.5;
                let fy = y as f32 + 0.5;
                let cx = (x0 + x1) * 0.5;
                let cy = (y0 + y1) * 0.5;
                let hx = (x1 - x0) * 0.5 - rad;
                let hy = (y1 - y0) * 0.5 - rad;
                let qx = (fx - cx).abs() - hx;
                let qy = (fy - cy).abs() - hy;
                let dist = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - rad;
                if dist <= 0.5 {
                    let cov = (0.5 - dist).clamp(0.0, 1.0);
                    let border = dist > -1.3;
                    let (r, g, b, a) = if border {
                        (180u8, 200u8, 232u8, (115.0 * cov) as u8)
                    } else {
                        (16u8, 20u8, 30u8, (238.0 * cov) as u8)
                    };
                    set_px(dst, x, y, r, g, b, a);
                }
            }
        }

        // 2. 11x11 zoomed pixel grid (`110x110` at x=19, y=14)
        let gx0 = (LOUPE_W - SAMPLE_N * ZOOM_CELL) / 2;
        let gy0 = 14;
        for sy in 0..SAMPLE_N {
            for sx in 0..SAMPLE_N {
                let [r, g, b] = st.samples[(sy * SAMPLE_N + sx) as usize];
                let px0 = gx0 + sx * ZOOM_CELL;
                let py0 = gy0 + sy * ZOOM_CELL;
                for dy in 0..ZOOM_CELL {
                    for dx in 0..ZOOM_CELL {
                        let grid_line = dx == 0 || dy == 0;
                        let (cr, cg, cb) = if grid_line {
                            (
                                ((r as u32 * 4 + 255) / 5) as u8,
                                ((g as u32 * 4 + 255) / 5) as u8,
                                ((b as u32 * 4 + 255) / 5) as u8,
                            )
                        } else {
                            (r, g, b)
                        };
                        set_px(dst, px0 + dx, py0 + dy, cr, cg, cb, 255);
                    }
                }
            }
        }

        // Outer border around pixel grid + crisp center target reticle
        let gw = SAMPLE_N * ZOOM_CELL;
        for k in -1..=gw {
            set_px(dst, gx0 + k, gy0 - 1, 210, 224, 246, 175);
            set_px(dst, gx0 + k, gy0 + gw, 210, 224, 246, 175);
            set_px(dst, gx0 - 1, gy0 + k, 210, 224, 246, 175);
            set_px(dst, gx0 + gw, gy0 + k, 210, 224, 246, 175);
        }
        let half = SAMPLE_N / 2;
        let rx0 = gx0 + half * ZOOM_CELL;
        let ry0 = gy0 + half * ZOOM_CELL;
        for k in 0..=ZOOM_CELL {
            set_px(dst, rx0 + k, ry0, 255, 255, 255, 255);
            set_px(dst, rx0 + k, ry0 + ZOOM_CELL, 255, 255, 255, 255);
            set_px(dst, rx0, ry0 + k, 255, 255, 255, 255);
            set_px(dst, rx0 + ZOOM_CELL, ry0 + k, 255, 255, 255, 255);
            set_px(dst, rx0 + k, ry0 - 1, 16, 18, 24, 235);
            set_px(dst, rx0 + k, ry0 + ZOOM_CELL + 1, 16, 18, 24, 235);
            set_px(dst, rx0 - 1, ry0 + k, 16, 18, 24, 235);
            set_px(dst, rx0 + ZOOM_CELL + 1, ry0 + k, 16, 18, 24, 235);
        }

        // 3. Live color swatch box on bottom-left (`24x24` at x=16, y=134)
        let (cr, cg, cb) = st.cur_rgb;
        for y in 134..158 {
            for x in 16..40 {
                let edge = x == 16 || x == 39 || y == 134 || y == 157;
                if edge {
                    set_px(dst, x, y, 226, 234, 248, 200);
                } else {
                    set_px(dst, x, y, cr, cg, cb, 255);
                }
            }
        }

        // 4. Crisp `#RRGGBB` + `R, G, B` text rendered via GDI DrawTextW, then fix alpha for ULW
        let face = wide("Segoe UI");
        let f_hex = CreateFontW(
            -14,
            0,
            0,
            0,
            FW_BOLD as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            0,
            CLEARTYPE_QUALITY as u32,
            (DEFAULT_PITCH | FF_SWISS) as u32,
            face.as_ptr(),
        );
        let f_rgb = CreateFontW(
            -11,
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            0,
            CLEARTYPE_QUALITY as u32,
            (DEFAULT_PITCH | FF_SWISS) as u32,
            face.as_ptr(),
        );
        SetBkMode(mem_dc, TRANSPARENT as i32);
        let hex_str = wide(&format!("#{cr:02X}{cg:02X}{cb:02X}"));
        let rgb_str = wide(&format!("{cr}, {cg}, {cb}"));
        let mut r1 = RECT {
            left: 44,
            top: 131,
            right: LOUPE_W - 10,
            bottom: 149,
        };
        let mut r2 = RECT {
            left: 44,
            top: 147,
            right: LOUPE_W - 10,
            bottom: 164,
        };
        let old_f = SelectObject(mem_dc, f_hex as _);
        SetTextColor(mem_dc, 0x00FF_FAFC);
        DrawTextW(mem_dc, hex_str.as_ptr(), (hex_str.len() - 1) as i32, &mut r1, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        SelectObject(mem_dc, f_rgb as _);
        SetTextColor(mem_dc, 0x00DE_C6B4);
        DrawTextW(mem_dc, rgb_str.as_ptr(), (rgb_str.len() - 1) as i32, &mut r2, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        SelectObject(mem_dc, old_f);
        DeleteObject(f_hex as _);
        DeleteObject(f_rgb as _);

        // Restore solid alpha on the card interior where GDI ClearType wrote alpha=0
        for y in 130..166 {
            for x in 42..(LOUPE_W - 8) {
                let i = ((y * LOUPE_W + x) * 4) as usize;
                dst[i + 3] = 238;
            }
        }

        // Position loupe cleanly offset from cursor (flipping near right/bottom screen edges)
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        let mut lx = pt.x + 20;
        let mut ly = pt.y + 20;
        if lx + LOUPE_W > vx + vw - 6 {
            lx = pt.x - LOUPE_W - 20;
        }
        if ly + LOUPE_H > vy + vh - 6 {
            ly = pt.y - LOUPE_H - 20;
        }
        let dst_pt = POINT { x: lx, y: ly };
        let src_pt = POINT { x: 0, y: 0 };
        let sz = SIZE {
            cx: LOUPE_W,
            cy: LOUPE_H,
        };
        let bf = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        SetWindowPos(st.loupe_hwnd, HWND_TOPMOST, lx, ly, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
        UpdateLayeredWindow(
            st.loupe_hwnd,
            scr_dc,
            &dst_pt,
            &sz,
            mem_dc as HDC,
            &src_pt,
            0,
            &bf,
            ULW_ALPHA,
        );

        SelectObject(mem_dc, old_bmp);
        DeleteObject(hbmp as _);
    }
    DeleteDC(mem_dc);
    ReleaseDC(null_mut(), scr_dc);
}

unsafe extern "system" fn picker_cover_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_SETCURSOR => {
            SetCursor(LoadCursorW(null_mut(), IDC_CROSS));
            return 1;
        }
        WM_LBUTTONDOWN => {
            PICKER_TLS.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    let mut pt = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut pt);
                    st.cur_rgb = sample_around_cursor(pt, &mut st.samples);
                    st.picked_rgb = Some(st.cur_rgb);
                }
            });
            PostQuitMessage(0);
            return 0;
        }
        WM_RBUTTONDOWN => {
            PostQuitMessage(0);
            return 0;
        }
        WM_KEYDOWN => {
            if wparam as u16 == VK_ESCAPE {
                PostQuitMessage(0);
                return 0;
            }
        }
        WM_TIMER => {
            if wparam == PICK_TIMER_ID {
                if (GetAsyncKeyState(VK_ESCAPE as i32) as u16 & 0x8000) != 0 {
                    PostQuitMessage(0);
                    return 0;
                }
                PICKER_TLS.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        let mut pt = POINT { x: 0, y: 0 };
                        GetCursorPos(&mut pt);
                        if pt.x != st.last_pt.x || pt.y != st.last_pt.y {
                            st.last_pt = pt;
                            st.cur_rgb = sample_around_cursor(pt, &mut st.samples);
                            render_and_push_loupe(st, pt);
                        }
                    }
                });
                return 0;
            }
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn run_eyedropper_loop(notify_hwnd: HWND, notify_msg: u32) {
    let hinst = GetModuleHandleW(null());
    let cover_cls = wide("LucentEyedropperCover");
    let loupe_cls = wide("LucentEyedropperLoupe");

    let wc_cover = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(picker_cover_wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: null_mut(),
        hCursor: LoadCursorW(null_mut(), IDC_CROSS),
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: cover_cls.as_ptr(),
    };
    let _ = RegisterClassW(&wc_cover);

    let wc_loupe = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(DefWindowProcW),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: null_mut(),
        hCursor: LoadCursorW(null_mut(), IDC_CROSS),
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: loupe_cls.as_ptr(),
    };
    let _ = RegisterClassW(&wc_loupe);

    let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
    let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
    let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(640);
    let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(480);

    let cover_hwnd = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        cover_cls.as_ptr(),
        null(),
        WS_POPUP,
        vx,
        vy,
        vw,
        vh,
        null_mut(),
        null_mut(),
        hinst,
        null(),
    );
    if cover_hwnd.is_null() {
        return;
    }
    // Alpha = 1/255: virtually invisible to the eye, yet captures all mouse clicks cleanly!
    SetLayeredWindowAttributes(cover_hwnd, 0, 1, LWA_ALPHA);

    let loupe_hwnd = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
        loupe_cls.as_ptr(),
        null(),
        WS_POPUP,
        0,
        0,
        LOUPE_W,
        LOUPE_H,
        null_mut(),
        null_mut(),
        hinst,
        null(),
    );
    if loupe_hwnd.is_null() {
        DestroyWindow(cover_hwnd);
        return;
    }

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    let mut samples = [[0u8; 3]; (SAMPLE_N * SAMPLE_N) as usize];
    let cur_rgb = sample_around_cursor(pt, &mut samples);

    let state = PickerState {
        loupe_hwnd,
        notify_hwnd,
        notify_msg,
        picked_rgb: None,
        last_pt: pt,
        cur_rgb,
        samples,
    };
    render_and_push_loupe(&state, pt);
    PICKER_TLS.with(|c| *c.borrow_mut() = Some(state));

    ShowWindow(cover_hwnd, SW_SHOWNOACTIVATE);
    ShowWindow(loupe_hwnd, SW_SHOWNOACTIVATE);
    SetTimer(cover_hwnd, PICK_TIMER_ID, 16, None);

    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    KillTimer(cover_hwnd, PICK_TIMER_ID);
    let result = PICKER_TLS.with(|c| c.borrow_mut().take());
    DestroyWindow(loupe_hwnd);
    DestroyWindow(cover_hwnd);

    if let Some(st) = result {
        if let Some((r, g, b)) = st.picked_rgb {
            let packed = ((r as usize) << 16) | ((g as usize) << 8) | (b as usize);
            PostMessageW(st.notify_hwnd, st.notify_msg, packed, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_math_and_units_accurately() {
        assert_eq!(eval_calc_input("1850 * 0.12").as_deref(), Some("222"));
        assert_eq!(eval_calc_input("(45 + 15) / 3").as_deref(), Some("20"));
        assert_eq!(eval_calc_input("250 * 15%").as_deref(), Some("37.5"));
        assert_eq!(eval_calc_input("2^10").as_deref(), Some("1024"));
        assert_eq!(eval_calc_input("16gb to mb").as_deref(), Some("16384 MB"));
        assert_eq!(eval_calc_input("100f to c").as_deref(), Some("37.777778 °C"));
        assert_eq!(eval_calc_input("180cm to ft").as_deref(), Some("5.905512 ft"));
        assert_eq!(eval_calc_input("10 / 0"), None);
    }
}
