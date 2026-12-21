#![windows_subsystem = "windows"]

mod aimonitor;
mod apps;
mod audio_mixer;
mod autostart;
mod calendar;
mod lyrics;
mod media;
mod media_bridge;
mod ole_drop;
mod optimizer;
mod osd;
mod render;
mod screentime;
mod speedtest;
mod spring;
mod sysinfo;
mod taskbar;
mod tools;
mod updater;
mod winkey;

use std::cell::RefCell;
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use aimonitor::{AiMonitorConfig, AiProvider, AuthStatus, ProviderQuota, QuotaBar};
use apps::{wide, DockItem, DockSettings, IconCache, SearchEntry, TrayEntry, WindowEntry};
use audio_mixer::{exe_stem_lower_from_path, AudioMixerSnapshot, DockAudioIndicators};
use calendar::{
    add_minutes_to_datetime, build_month_grid, next_month, prev_month, CalendarNotes, FocusTimer,
    ReminderItem, Ymd,
};
use media::{MediaAction, MediaSnapshot};
use ole_drop::{DropTargetKind, OleDropEvent, DROPEFFECT_LINK, DROPEFFECT_NONE};
use optimizer::{
    MemHealth, OptSortBy, OptimizeOptions, OptimizerEngine, PowerMode, TopAppEntry,
};
use osd::{OsdKind, OsdState};
use render::{
    ai_max_scroll, ai_popup_hit_test, audio_app_pct_from_x, brightness_pct_from_x,
    calendar_popup_hit_test, clock_w_for_format, corner_clock_size, control_popup_hit_test,
    control_popup_size, control_volume_pct_from_x, launcher_hit_test, magnify_scale,
    media_pill_active_rect, media_pill_canvas_h, media_pill_hit_test,
    media_seek_frac_from_x, media_speed_from_x, media_speed_presets, optimizer_popup_hit_test,
    power_popup_hit_test, preview_close_hit, reminder_popup_hit_test, render_ai_popup,
    render_calendar_popup, render_control_popup, render_corner_clock, render_dock, render_launcher,
    render_media_pill, render_optimizer_popup, render_osd_popup, render_power_popup,
    render_preview_header, render_reminder_popup, render_scale, render_tray_popup,
    render_usage_popup, render_winlist_popup, scale_px, set_glass_theme, set_render_scale,
    tray_popup_hit_test, tray_popup_size, usage_popup_hit_test, winlist_popup_hit_test,
    winlist_popup_size, AiHit, AiPage, CalendarHit, CalendarPage, ControlHit, ControlPage, DockHit,
    DockMetrics, GrokField, LauncherHit, MediaDrawerMode, MediaPillHit, MediaPillView, OptHit,
    OptPage, PowerHit, ReminderPopupHit,
    TextPainter, TrayHit, UsageHit, WinListHit, AI_H, AI_W, CAL_H, CAL_W, CTRL_H_COMPACT,
    CTRL_SUB_MAX_ROWS, CTRL_W, LAUNCHER_H, LAUNCHER_MAX_ROWS, LAUNCHER_W, MEDIA_H, MEDIA_W, OPT_H,
    OPT_W, OSD_H, OSD_W, POWER_H, POWER_W, PREVIEW_HEADER_H, REM_H, REM_W, USAGE_H, USAGE_W,
    WINLIST_W,
};
use screentime::ScreenTimeTracker;
use speedtest::{SpeedPhase, SpeedTestHandle, SpeedTestSnapshot};
use spring::Spring;
use sysinfo::{
    BtDevice, ClockFormat, DriveInfo, KeepAwakeMode, KeepAwakeState, NetSpeedMeter, NetSpeedSample,
    SysSnapshot, Telemetry, WifiNetwork,
};
use taskbar::TaskbarMode;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, RECT, SIZE,
    WPARAM,
};
use windows_sys::Win32::Graphics::Dwm::{
    DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmSetWindowAttribute,
    DwmUnregisterThumbnail, DwmUpdateThumbnailProperties, DWMWCP_ROUND, DWMWA_BORDER_COLOR,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY,
    DWM_TNP_RECTDESTINATION, DWM_TNP_VISIBLE,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, CreateSolidBrush, DeleteDC,
    DeleteObject, EndPaint, EnumDisplayMonitors, FillRect, GetMonitorInfoW, InvalidateRect,
    MonitorFromPoint, ScreenToClient, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HBRUSH, HDC, HGDIOBJ,
    HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, PAINTSTRUCT,
    SRCCOPY,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Power::SetSuspendState;
use windows_sys::Win32::System::Shutdown::LockWorkStation;
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, CreateMutexW, GetCurrentThreadId,
};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT, VK_BACK, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_LBUTTON, VK_LWIN, VK_MENU,
    VK_RBUTTON, VK_RETURN, VK_RWIN, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, BringWindowToTop, ChangeWindowMessageFilterEx, CreatePopupMenu, CreateWindowExW,
    DefWindowProcW, DestroyMenu, DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos,
    GetForegroundWindow, GetMessageW, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId,
    IsWindowVisible, IsZoomed,
    KillTimer, LoadCursorW, LoadIconW, PostMessageW, PostQuitMessage, RegisterClassExW,
    RegisterWindowMessageW, SetCursor,
    SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, TrackPopupMenu, TranslateMessage,
    UpdateLayeredWindow, GWL_EXSTYLE, GWL_STYLE, HTCLIENT, HTTRANSPARENT, HWND_TOPMOST, IDC_ARROW,
    IDC_HAND, IDC_SIZEALL,
    MA_NOACTIVATE, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, MSGFLT_ALLOW,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, ULW_ALPHA, WA_INACTIVE,
    WM_ACTIVATE, WM_CAPTURECHANGED, WM_CHAR, WM_DESTROY, WM_DROPFILES, WM_ENDSESSION,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_NCHITTEST, WM_PAINT, WM_QUERYENDSESSION, WM_RBUTTONUP, WM_SETCURSOR,
    WM_TIMER, WM_USER, WNDCLASSEXW, WS_BORDER, WS_CAPTION, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_THICKFRAME,
};

const WM_DISPLAYCHANGE: u32 = 0x007E;
const WM_DPICHANGED: u32 = 0x02E0;
const WM_POWERBROADCAST: u32 = 0x0218;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_COPYGLOBALDATA: u32 = 0x0049;
const WM_TOGGLE_LAUNCHER: u32 = WM_USER + 10;
const WM_EMERGENCY_RESTORE: u32 = WM_USER + 11;
const WM_OSD_HOTKEY: u32 = WM_USER + 12;
const WM_MEDIA_READY: u32 = WM_USER + 15;
const WM_AI_READY: u32 = WM_USER + 16;
const WM_MEDIA_WATCH: u32 = WM_USER + 17;
const WM_AI_BADGES_READY: u32 = WM_USER + 18;
const WM_COLOR_PICKED: u32 = WM_USER + 19;
const WM_LYRICS_READY: u32 = WM_USER + 20;
const WM_MEDIA_BRIDGE: u32 = WM_USER + 21;

static LATEST_MEDIA: OnceLock<Mutex<MediaSnapshot>> = OnceLock::new();

fn latest_media_slot() -> &'static Mutex<MediaSnapshot> {
    LATEST_MEDIA.get_or_init(|| Mutex::new(MediaSnapshot::default()))
}

static LATEST_AI: OnceLock<Mutex<Vec<(usize, ProviderQuota)>>> = OnceLock::new();

fn latest_ai_slot() -> &'static Mutex<Vec<(usize, ProviderQuota)>> {
    LATEST_AI.get_or_init(|| Mutex::new(Vec::new()))
}
const WM_CTRL_REFRESH: u32 = WM_USER + 14;
const WM_SPEED_UPDATE: u32 = WM_USER + 13;
const CTRL_OP_BT_MASK: usize = 0x4000_0000;
const CTRL_OP_WIFI_MASK: usize = 0x8000_0000;

unsafe fn read_clipboard_text(owner: HWND) -> Option<String> {
    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd: HWND) -> i32;
        fn GetClipboardData(format: u32) -> *mut c_void;
        fn CloseClipboard() -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalLock(hmem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(hmem: *mut c_void) -> i32;
    }
    const CF_UNICODETEXT: u32 = 13;
    if OpenClipboard(owner) == 0 {
        return None;
    }
    let hdata = GetClipboardData(CF_UNICODETEXT);
    let mut out = None;
    if !hdata.is_null() {
        let ptr = GlobalLock(hdata) as *const u16;
        if !ptr.is_null() {
            let mut len = 0usize;
            while len < 256 && *ptr.add(len) != 0 {
                len += 1;
            }
            let raw = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
            GlobalUnlock(hdata);
            out = Some(raw);
        }
    }
    CloseClipboard();
    out
}

unsafe fn write_clipboard_text(owner: HWND, text: &str) -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd: HWND) -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(format: u32, hmem: *mut c_void) -> *mut c_void;
        fn CloseClipboard() -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
        fn GlobalLock(hmem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(hmem: *mut c_void) -> i32;
        fn GlobalFree(hmem: *mut c_void) -> *mut c_void;
    }
    const CF_UNICODETEXT: u32 = 13;
    const GMEM_MOVEABLE: u32 = 0x0002;
    let mut wide_buf: Vec<u16> = text.encode_utf16().collect();
    wide_buf.push(0);
    let bytes = wide_buf.len() * std::mem::size_of::<u16>();
    let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
    if hmem.is_null() {
        return false;
    }
    let ptr = GlobalLock(hmem) as *mut u16;
    if ptr.is_null() {
        GlobalFree(hmem);
        return false;
    }
    std::ptr::copy_nonoverlapping(wide_buf.as_ptr(), ptr, wide_buf.len());
    GlobalUnlock(hmem);
    if OpenClipboard(owner) == 0 {
        GlobalFree(hmem);
        return false;
    }
    EmptyClipboard();
    let ok = !SetClipboardData(CF_UNICODETEXT, hmem).is_null();
    CloseClipboard();
    if !ok {
        GlobalFree(hmem);
    }
    ok
}

static WM_TASKBARCREATED: AtomicU32 = AtomicU32::new(0);

const TIMER_ANIM: usize = 1;
const TIMER_POLL: usize = 2;
const TIMER_PEEK: usize = 3;
const TIMER_VOL_CLICK: usize = 4;
const TIMER_WINLIST_HOVER: usize = 5;
const TIMER_PREVIEW_HOVER: usize = 6;
const TIMER_SINGLE_PREVIEW: usize = 7;
const TIMER_BAT_CLICK: usize = 8;
const TIMER_TERM_CLICK: usize = 9;
const TIMER_STATS_CLICK: usize = 10;
const TIMER_START_CLICK: usize = 11;
const TIMER_MEDIA_EQ: usize = 12;
const TIMER_OSD_HIDE: usize = 13;
const TIMER_MEDIA_DISMISS: usize = 14;

const CMD_TB_HIDDEN: usize = 2001;
const CMD_TB_AUTOHIDE: usize = 2002;
const CMD_TB_NATIVE: usize = 2003;
const CMD_TOGGLE_AUTOHIDE_DOCK: usize = 2004;
const CMD_TOGGLE_WINKEY: usize = 2005;
const CMD_TOGGLE_AUTOSTART: usize = 2006;
const CMD_EXIT: usize = 2008;
const CMD_SIZE_85: usize = 2009;
const CMD_SIZE_100: usize = 2010;
const CMD_SIZE_115: usize = 2011;
const CMD_SIZE_130: usize = 2012;
const CMD_TOGGLE_SHOW_PIN_TAB: usize = 2013;
const CMD_TOGGLE_CUSTOM_CALENDAR: usize = 2014;
const CMD_TOGGLE_MEDIA_PILL: usize = 2015;
const CMD_TOGGLE_CORNER_CLOCK: usize = 2016;
const CMD_CHECK_UPDATES: usize = 2017;
const CMD_THEME_BASE: usize = 2100; // 2100..=2104 (Obsidian, Midnight, Emerald, Graphite, Accent)
const CMD_MON_PRIMARY: usize = 2200;
const CMD_MON_FOLLOW: usize = 2201;
const CMD_MON_INDEX_BASE: usize = 2202; // 2202..=2217
const CORNER_CLOCK_MAX_ALPHA: u8 = 148;

const CMD_APP_NEW: usize = 3001;
const CMD_APP_PIN: usize = 3002;
const CMD_APP_CLOSE: usize = 3003;
const CMD_APP_MUTE: usize = 3004;

const MF_OWNERDRAW_FLAG: u32 = 0x0000_0100;
const WM_MEASUREITEM_MSG: u32 = 0x002C;
const WM_DRAWITEM_MSG: u32 = 0x002B;
const ODS_SELECTED_FLAG: u32 = 0x0001;

#[repr(C)]
struct MeasureItemRaw {
    ctl_type: u32,
    ctl_id: u32,
    item_id: u32,
    item_width: u32,
    item_height: u32,
    item_data: usize,
}

#[repr(C)]
struct DrawItemRaw {
    ctl_type: u32,
    ctl_id: u32,
    item_id: u32,
    item_action: u32,
    item_state: u32,
    hwnd_item: HWND,
    hdc: windows_sys::Win32::Graphics::Gdi::HDC,
    rc_item: RECT,
    item_data: usize,
}

const CMD_TRAY_OPEN: usize = 4001;
const CMD_TRAY_PIN: usize = 4002;
const CMD_TRAY_QUIT: usize = 4003;

const CMD_WIFI_CONN: usize = 5001;
const CMD_WIFI_PROPS: usize = 5002;
const CMD_WIFI_FORGET: usize = 5003;

const CMD_TERM_CMD: usize = 6001;
const CMD_TERM_CMD_ADMIN: usize = 6002;
const CMD_TERM_PS: usize = 6003;
const CMD_TERM_PS_ADMIN: usize = 6004;

const DOCK_BOTTOM_MARGIN: i32 = 18;

#[derive(Copy, Clone, Debug)]
struct DragState {
    cur_idx: usize,
    start_x: f32,
    active: bool,
}

struct DibSurface {
    dc: HDC,
    bmp: HBITMAP,
    old_bmp: HGDIOBJ,
    bits: *mut u8,
    w: i32,
    h: i32,
}

impl DibSurface {
    const fn empty() -> Self {
        Self {
            dc: null_mut(),
            bmp: null_mut(),
            old_bmp: null_mut(),
            bits: null_mut(),
            w: 0,
            h: 0,
        }
    }

    unsafe fn ensure(&mut self, w: i32, h: i32) {
        if w <= 0 || h <= 0 {
            return;
        }
        if self.w == w && self.h == h && !self.dc.is_null() && !self.bits.is_null() {
            return;
        }
        self.destroy();
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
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
        let mut bits: *mut c_void = null_mut();
        let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            if !bmp.is_null() {
                DeleteObject(bmp as _);
            }
            DeleteDC(dc);
            return;
        }
        let old_bmp = SelectObject(dc, bmp as _);
        self.dc = dc;
        self.bmp = bmp;
        self.old_bmp = old_bmp;
        self.bits = bits as *mut u8;
        self.w = w;
        self.h = h;
    }

    unsafe fn destroy(&mut self) {
        if !self.dc.is_null() && !self.old_bmp.is_null() {
            SelectObject(self.dc, self.old_bmp);
            self.old_bmp = null_mut();
        }
        if !self.bmp.is_null() {
            DeleteObject(self.bmp as _);
            self.bmp = null_mut();
        }
        if !self.dc.is_null() {
            DeleteDC(self.dc);
            self.dc = null_mut();
        }
        self.bits = null_mut();
        self.w = 0;
        self.h = 0;
    }
}

impl Drop for DibSurface {
    fn drop(&mut self) {
        unsafe {
            self.destroy();
        }
    }
}

unsafe fn push_dib(hwnd: HWND, dib: &DibSurface, pos: Option<(i32, i32)>) {
    push_dib_alpha(hwnd, dib, pos, 255);
}

unsafe fn push_dib_alpha(hwnd: HWND, dib: &DibSurface, pos: Option<(i32, i32)>, alpha: u8) {
    if hwnd.is_null() || dib.dc.is_null() || dib.w <= 0 || dib.h <= 0 {
        return;
    }
    let src_pt = POINT { x: 0, y: 0 };
    let sz = SIZE {
        cx: dib.w,
        cy: dib.h,
    };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: alpha,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let dst_pt = pos.map(|(x, y)| POINT { x, y });
    let dst_ptr = match &dst_pt {
        Some(p) => p as *const POINT,
        None => null(),
    };
    UpdateLayeredWindow(
        hwnd,
        null_mut(),
        dst_ptr,
        &sz,
        dib.dc,
        &src_pt,
        0,
        &blend,
        ULW_ALPHA,
    );
}

/// Hints Windows to move cold, untouched initialization pages (e.g. one-time COM / Shell / WIC
/// icon-extraction pages) out of Private Working Set to the RAM standby list with zero visual impact.
unsafe fn trim_working_set() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn SetProcessWorkingSetSize(h: *mut c_void, min: usize, max: usize) -> i32;
    }
    let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum PopupAnimKind {
    None,
    Launcher,
    Tray,
    Power,
    Control,
    Calendar,
    Ai,
    Usage,
    Optimizer,
    WinList,
}

struct DockApp {
    dock_hwnd: HWND,
    launcher_hwnd: HWND,
    tray_hwnd: HWND,
    power_hwnd: HWND,
    control_hwnd: HWND,
    calendar_hwnd: HWND,
    ai_hwnd: HWND,
    usage_hwnd: HWND,
    opt_hwnd: HWND,
    osd_hwnd: HWND,
    rem_hwnd: HWND,
    media_hwnd: HWND,
    corner_clock_hwnd: HWND,
    winlist_hwnd: HWND,
    preview_hwnd: HWND,
    preview_brush: HBRUSH,

    text: TextPainter,
    telemetry: Telemetry,
    sys: SysSnapshot,
    icons: IconCache,

    pinned: Vec<(String, String)>,
    items: Vec<DockItem>,
    metrics: DockMetrics,
    scales: Vec<f32>,
    scale_springs: Vec<Spring>,
    target_scales: Vec<f32>,
    dock_slide_spring: Spring,
    popup_spring: Spring,
    popup_anim_kind: PopupAnimKind,
    popup_anim_pos: (i32, i32),

    screen_rect: RECT,
    hover: DockHit,
    cursor_x: f32,
    cursor_inside: bool,
    tracking_mouse: bool,
    animating: bool,
    last_anim: Instant,

    auto_hide_dock: bool,
    dock_size_pct: u32,
    show_pin_tab: bool,
    custom_calendar: bool,
    clock_fmt: ClockFormat,
    focus_auto_dnd: bool,
    reminder_popups: bool,
    reminder_chime: bool,
    reminder_pos: u8,
    reminder_snooze_mins: u8,
    floating_media_pill: bool,
    media_lyrics_mode: u8,
    media_auto_pip: bool,
    media_speed_max_x10: u8,
    media_ambient_glow: bool,
    media_click_focus: bool,
    media_always_show: bool,
    media_dock_edge: u8,
    media_top_x_pct: u16,
    media_side_y_pct: u16,
    show_corner_clock: bool,
    opt_eco_mode: bool,
    opt_timer_throttle: bool,
    opt_trim_ram: bool,
    opt_auto_restore: bool,
    opt_clean_temp: bool,
    opt_auto_eco_battery: bool,
    opt_auto_boost_fullscreen: bool,
    auto_eco_battery_applied: bool,
    auto_boost_fs_applied: bool,
    glass_theme: u8,
    monitor_mode: u8,
    keep_awake: KeepAwakeState,
    net_meter: NetSpeedMeter,
    net_speed: NetSpeedSample,
    audio_mixer: AudioMixerSnapshot,
    dock_audio_ind: DockAudioIndicators,
    audio_drag_app_idx: Option<usize>,
    // Spring-loaded OLE drag-and-drop state (file/text/link hover -> auto-switch or open Window Picker)
    ole_drag_active: bool,
    ole_drag_pinnable: bool,
    ole_drag_app_idx: Option<usize>,
    ole_drag_win_idx: Option<usize>,
    ole_drag_since: Instant,
    ole_drag_triggered: bool,
    ui_scale: f32,
    dock_hidden_for_fullscreen: bool,
    dock_slide: f32, // 0.0 = visible, 1.0 = slid below screen
    dock_slide_target: f32,
    last_dock_active: Instant,
    menu_open: bool,
    vol_click_pending: bool,
    bat_click_pending: bool,
    term_click_pending: bool,
    stats_click_pending: bool,
    start_click_pending: bool,
    last_external_fg_hwnd: HWND,
    drag: Option<DragState>,
    context_app_idx: Option<usize>,

    // Optional Quick App Search Launcher state
    launcher_open: bool,
    last_launcher_close: Instant,
    search_index: Vec<SearchEntry>,
    search_query: String,
    search_selected: usize,
    launcher_hover: LauncherHit,
    tracking_launcher_mouse: bool,

    // Hidden Tray Icons (`^`) popup state
    tray_open: bool,
    last_tray_close: Instant,
    tray_entries: Vec<TrayEntry>,
    tray_drives: Vec<DriveInfo>,
    tray_drives_expanded: bool,
    tray_hover: TrayHit,
    tracking_tray_mouse: bool,

    // Liquid-Glass Battery & Power popup state
    power_open: bool,
    last_power_close: Instant,
    power_hover: PowerHit,
    power_confirm: Option<PowerHit>,
    brightness_dragging: bool,
    tracking_power_mouse: bool,

    // Liquid-Glass Quick Control Center popup state (Wi-Fi, Bluetooth, Hamburger More, Volume)
    control_open: bool,
    control_page: ControlPage,
    control_expanded: bool,
    last_control_close: Instant,
    control_hover: ControlHit,
    volume_dragging: bool,
    tracking_control_mouse: bool,
    wifi_networks: Vec<WifiNetwork>,
    bt_devices: Vec<BtDevice>,
    control_sub_scroll: usize,
    control_status: String,
    wifi_pw_ssid: Option<String>,
    wifi_pw_text: String,
    bt_op_gen: usize,
    bt_op_busy: bool,
    wifi_op_gen: usize,
    wifi_op_busy: bool,
    speed_handle: Option<SpeedTestHandle>,
    speed_snapshot: SpeedTestSnapshot,
    speed_gen: usize,
    speed_return_page: ControlPage,
    radio_poll_ticks: u32,

    // Liquid-Glass Custom Calendar, Notes, Focus Session & Clock Format popup state
    calendar_open: bool,
    last_calendar_close: Instant,
    calendar_page: CalendarPage,
    calendar_view_year: i32,
    calendar_view_month: u32,
    calendar_selected: Ymd,
    calendar_hover: CalendarHit,
    tracking_calendar_mouse: bool,
    calendar_notes: CalendarNotes,
    calendar_rem_scroll: usize,
    calendar_picked_time: Option<(u8, u8)>,
    calendar_time_picker_open: bool,
    calendar_expanded_note_id: Option<u64>,
    calendar_editing_note_id: Option<u64>,
    calendar_note_editing: bool,
    calendar_note_select_all: bool,
    calendar_note_draft: String,
    calendar_copied_until: Option<Instant>,
    calendar_last_note_click: Option<(u64, Instant)>,
    calc_expr: String,
    calc_copied_until: Option<Instant>,
    focus_timer: FocusTimer,

    // Floating Liquid-Glass Reminder Alarm Popup state (on-demand DIB, non-focus-stealing)
    rem_open: bool,
    rem_item: Option<ReminderItem>,
    rem_hover: ReminderPopupHit,
    rem_spring: Spring,
    tracking_rem_mouse: bool,

    // Now Playing media session + Isle-style Dynamic-Island Floating Top Media Pill
    media: MediaSnapshot,
    media_gen: usize,
    media_pill_shown: bool,
    media_pill_hovered: bool,
    media_pill_hover: MediaPillHit,
    media_reveal_spring: Spring,
    media_expand_spring: Spring,
    media_eq_phase: f32,
    media_paused_since: Option<Instant>,
    media_dismissed_title: Option<String>,
    media_seek_drag_ms: Option<u64>,
    media_fg_ticks: u8,
    tracking_media_mouse: bool,
    media_drawer: MediaDrawerMode,
    media_drawer_mouse_was_down: bool,
    media_speed_rate: f32,
    media_speed_dragging: bool,
    media_lyrics: Option<lyrics::TrackLyrics>,
    media_lyrics_key: String,
    media_lyrics_gen: usize,
    media_bridge: media_bridge::BridgeState,
    media_was_source_fg: bool,
    media_auto_pip_sent_title: Option<String>,
    media_pos_drag_start: Option<(i32, i32)>,
    media_pos_dragging: bool,

    // Floating OSD pill (Volume, Brightness, Charging, Caps Lock, DND, Energy Saver, Night Light)
    osd: OsdState,
    osd_shown: bool,

    // AI Limit Monitor popup state (on-demand async fetch, 0% idle network & RAM)
    ai_open: bool,
    last_ai_close: Instant,
    ai_page: AiPage,
    ai_hover: AiHit,
    ai_scroll: usize,
    ai_gen: [usize; 4],
    tracking_ai_mouse: bool,
    ai_cfg: AiMonitorConfig,
    ai_auth: [AuthStatus; 4],
    ai_cli_installed: [bool; 4],
    ai_quotas: [ProviderQuota; 4],
    grok_field: GrokField,
    grok_team_draft: String,
    grok_key_draft: String,
    peek_timer_ms: u32,
    popup_opened_at: Instant,
    ai_cli_scan_started: bool,
    ai_lowest_pct: Option<u32>,
    ai_tooltip_cache: Option<String>,
    ai_reset_notified: Vec<(u8, String, u64)>,
    ai_low_notified: Vec<(u8, String, u64)>,

    // Screen Time Today popup state (1 Hz AFK-aware active app tracker)
    usage_open: bool,
    last_usage_close: Instant,
    usage_hover: UsageHit,
    tracking_usage_mouse: bool,
    screentime: ScreenTimeTracker,

    // Centered System Health & Smart Optimizer popup state (2x click Show Desktop)
    opt_open: bool,
    last_opt_close: Instant,
    opt_page: OptPage,
    opt_hover: OptHit,
    tracking_opt_mouse: bool,
    opt_sort_by: OptSortBy,
    opt_mem: MemHealth,
    opt_power_actual: PowerMode,
    opt_power_effective: PowerMode,
    opt_top_apps: Vec<TopAppEntry>,
    opt_status_msg: String,
    opt_status_is_result: bool,
    optimizer: OptimizerEngine,

    // Liquid-Glass Multi-Window Picker popup state (e.g. multiple RDP / Chrome / Explorer windows)
    winlist_open: bool,
    winlist_by_hover: bool,
    last_winlist_close: Instant,
    winlist_last_hover: Instant,
    winlist_app_key: String,
    winlist_app_label: String,
    winlist_launch_path: String,
    winlist_entries: Vec<WindowEntry>,
    winlist_hover: WinListHit,
    winlist_rect: (i32, i32, i32, i32),
    winlist_pending_idx: Option<usize>,
    tracking_winlist_mouse: bool,

    // Live GPU DWM Window Preview popup (Window Picker row hover OR single-window dock icon hover)
    preview_open: bool,
    preview_from_dock: bool,
    preview_thumb: isize,
    preview_target_hwnd: HWND,
    preview_rect: (i32, i32, i32, i32),
    preview_logical_w: i32,
    preview_last_hover: Instant,
    preview_title: String,
    preview_app_key: String,
    preview_launch_path: String,
    preview_close_hover: bool,
    tracking_preview_mouse: bool,
    preview_pending_row: Option<usize>,
    single_preview_pending_idx: Option<usize>,

    dock_dib: DibSurface,
    launcher_dib: DibSurface,
    tray_dib: DibSurface,
    power_dib: DibSurface,
    control_dib: DibSurface,
    calendar_dib: DibSurface,
    ai_dib: DibSurface,
    usage_dib: DibSurface,
    opt_dib: DibSurface,
    osd_dib: DibSurface,
    rem_dib: DibSurface,
    media_dib: DibSurface,
    corner_clock_dib: DibSurface,
    corner_clock_shown: bool,
    corner_clock_alpha: u8,
    corner_clock_pos: (i32, i32),
    corner_clock_last_key: (String, String, Option<String>, bool, i32, i32),
    winlist_dib: DibSurface,
    preview_hdr_dib: DibSurface,
    last_dock_rect: (i32, i32, i32, i32),
    dock_shown: bool,
}

thread_local! {
    static APP: RefCell<Option<DockApp>> = const { RefCell::new(None) };
}

fn with_app<R>(f: impl FnOnce(&mut DockApp) -> R) -> Option<R> {
    APP.with(|a| {
        if let Ok(mut b) = a.try_borrow_mut() {
            b.as_mut().map(f)
        } else {
            None
        }
    })
}

fn with_app_ref<R>(f: impl FnOnce(&DockApp) -> R) -> Option<R> {
    APP.with(|a| {
        if let Ok(b) = a.try_borrow() {
            b.as_ref().map(f)
        } else {
            None
        }
    })
}

unsafe fn monitor_dpi_for_rect(r: &RECT) -> u32 {
    type FnGetDpiForMonitor = extern "system" fn(*mut c_void, u32, *mut u32, *mut u32) -> i32;
    static PROC: OnceLock<Option<FnGetDpiForMonitor>> = OnceLock::new();
    let get_dpi = PROC.get_or_init(|| {
        let dll = wide("shcore.dll");
        let h = LoadLibraryW(dll.as_ptr());
        if h.is_null() {
            return None;
        }
        GetProcAddress(h, b"GetDpiForMonitor\0".as_ptr()).map(|p| std::mem::transmute(p))
    });
    if let Some(func) = get_dpi {
        let pt = POINT {
            x: (r.left + r.right) / 2,
            y: (r.top + r.bottom) / 2,
        };
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut dx: u32 = 96;
        let mut dy: u32 = 96;
        if func(mon as *mut c_void, 0 /* MDT_EFFECTIVE_DPI */, &mut dx, &mut dy) == 0 && dx >= 72 {
            return dx.clamp(72, 384);
        }
    }
    96
}

#[derive(Copy, Clone)]
struct MonitorEntry {
    rect: RECT,
    is_primary: bool,
}

unsafe fn enumerate_monitors() -> Vec<MonitorEntry> {
    unsafe extern "system" fn enum_cb(
        hmon: HMONITOR,
        _hdc: HDC,
        _lprc: *mut RECT,
        lparam: LPARAM,
    ) -> i32 {
        let out = &mut *(lparam as *mut Vec<MonitorEntry>);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut mi) != 0 {
            out.push(MonitorEntry {
                rect: mi.rcMonitor,
                is_primary: (mi.dwFlags & 1 /* MONITORINFOF_PRIMARY */) != 0,
            });
        }
        1
    }
    let mut list: Vec<MonitorEntry> = Vec::new();
    EnumDisplayMonitors(
        null_mut(),
        null(),
        Some(enum_cb),
        &mut list as *mut Vec<MonitorEntry> as LPARAM,
    );
    if list.is_empty() {
        list.push(MonitorEntry {
            rect: primary_monitor_rect(),
            is_primary: true,
        });
    } else {
        // Stable deterministic ordering: Primary first, then left-to-right
        list.sort_by(|a, b| {
            b.is_primary
                .cmp(&a.is_primary)
                .then_with(|| a.rect.left.cmp(&b.rect.left))
                .then_with(|| a.rect.top.cmp(&b.rect.top))
        });
    }
    list
}

unsafe fn monitor_rect_for_point(pt: POINT) -> RECT {
    let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(mon, &mut mi) != 0 {
        mi.rcMonitor
    } else {
        primary_monitor_rect()
    }
}

unsafe fn resolve_target_monitor_rect(mode: u8) -> RECT {
    match mode {
        0 => primary_monitor_rect(),
        1 => {
            let mut pt: POINT = std::mem::zeroed();
            if GetCursorPos(&mut pt) != 0 {
                monitor_rect_for_point(pt)
            } else {
                primary_monitor_rect()
            }
        }
        n => {
            let idx = (n - 2) as usize;
            let mons = enumerate_monitors();
            mons.get(idx)
                .map(|m| m.rect)
                .unwrap_or_else(|| primary_monitor_rect())
        }
    }
}

#[inline(always)]
fn to_logical_i32(phys: i32) -> i32 {
    let s = render_scale();
    if (s - 1.0).abs() < 0.001 {
        phys
    } else {
        (phys as f32 / s).round() as i32
    }
}

#[inline(always)]
fn to_logical_f32(phys: i32) -> f32 {
    let s = render_scale();
    if (s - 1.0).abs() < 0.001 {
        phys as f32
    } else {
        phys as f32 / s
    }
}

unsafe fn primary_monitor_rect() -> RECT {
    let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(mon, &mut mi) != 0 {
        mi.rcMonitor
    } else {
        RECT {
            left: 0,
            top: 0,
            right: 1366,
            bottom: 768,
        }
    }
}

unsafe fn is_fullscreen_active(&mon: &RECT, own: &[HWND]) -> bool {
    let fg = GetForegroundWindow();
    if fg.is_null() || own.contains(&fg) || IsWindowVisible(fg) == 0 {
        return false;
    }
    // Maximized normal apps (Chrome, Antigravity, VS Code, Explorer) are NOT fullscreen games!
    if IsZoomed(fg) != 0 {
        return false;
    }
    let style = GetWindowLongW(fg, GWL_STYLE) as u32;
    if (style & (WS_CAPTION | WS_THICKFRAME)) != 0 {
        return false;
    }
    let mut r: RECT = std::mem::zeroed();
    if GetWindowRect(fg, &mut r) == 0 {
        return false;
    }
    // Exclude desktop shell & UWP system flyout windows
    let mut cls = [0u16; 64];
    let len = windows_sys::Win32::UI::WindowsAndMessaging::GetClassNameW(
        fg,
        cls.as_mut_ptr(),
        cls.len() as i32,
    );
    if len > 0 {
        let name = String::from_utf16_lossy(&cls[..len as usize]);
        if matches!(
            name.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "Windows.UI.Core.CoreWindow"
                | "ApplicationManager_DesktopShellWindow"
        ) {
            return false;
        }
    }
    // Must actually cover the primary monitor (ignores fullscreen apps on secondary monitors!)
    r.left <= mon.left + 2
        && r.top <= mon.top + 2
        && r.right >= mon.right - 2
        && r.bottom >= mon.bottom - 2
}

impl DockApp {
    unsafe fn sync_ui_scale(&mut self) {
        let dpi_scale = monitor_dpi_for_rect(&self.screen_rect) as f32 / 96.0;
        let next = (dpi_scale * (self.dock_size_pct as f32 / 100.0)).clamp(0.75, 3.0);
        if (self.ui_scale - next).abs() > 0.004 || (render_scale() - next).abs() > 0.004 {
            self.ui_scale = next;
            set_render_scale(next);
            self.text.ensure_scale(next);
            self.last_dock_rect = (0, 0, 0, 0);
        }
    }

    fn is_fully_hidden(&self) -> bool {
        self.dock_hidden_for_fullscreen
            || (self.auto_hide_dock && self.dock_slide >= 0.995 && self.dock_slide_target >= 0.995)
    }

    fn dock_rest_origin(&self) -> (i32, i32) {
        let sw = self.screen_rect.right - self.screen_rect.left;
        let cw_p = scale_px(self.metrics.canvas_w);
        let pill_h_p = scale_px(self.metrics.pill_h);
        let pill_y_p = scale_px(self.metrics.pill_y);
        let margin_p = scale_px(DOCK_BOTTOM_MARGIN);
        let x = self.screen_rect.left + (sw - cw_p) / 2;
        let base_y = self.screen_rect.bottom - margin_p - pill_h_p - pill_y_p;
        (x, base_y)
    }

    fn dock_origin(&self) -> (i32, i32) {
        let (x, base_y) = self.dock_rest_origin();
        let pill_h_p = scale_px(self.metrics.pill_h);
        let margin_p = scale_px(DOCK_BOTTOM_MARGIN);
        let slide_px = (self.dock_slide * (pill_h_p + margin_p + scale_px(22)) as f32).round() as i32;
        (x, base_y + slide_px)
    }

    unsafe fn sync_dock_window(&mut self, force_topmost: bool) {
        if self.is_fully_hidden() {
            if self.dock_shown {
                self.dock_shown = false;
                ShowWindow(self.dock_hwnd, SW_HIDE);
            }
            return;
        }

        let (dx, dy) = self.dock_origin();
        let cw = scale_px(self.metrics.canvas_w);
        let ch = scale_px(self.metrics.canvas_h);
        let rect = (dx, dy, cw, ch);

        if !self.dock_shown || force_topmost {
            self.last_dock_rect = rect;
            SetWindowPos(self.dock_hwnd, HWND_TOPMOST, dx, dy, cw, ch, SWP_NOACTIVATE);
            if !self.dock_shown {
                self.dock_shown = true;
                ShowWindow(self.dock_hwnd, SW_SHOWNOACTIVATE);
            }
        } else if rect != self.last_dock_rect {
            self.last_dock_rect = rect;
            SetWindowPos(
                self.dock_hwnd,
                HWND_TOPMOST,
                dx,
                dy,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
    }

    unsafe fn cancel_vol_click(&mut self) {
        if self.vol_click_pending {
            self.vol_click_pending = false;
            KillTimer(self.dock_hwnd, TIMER_VOL_CLICK);
        }
    }

    unsafe fn cancel_bat_click(&mut self) {
        if self.bat_click_pending {
            self.bat_click_pending = false;
            KillTimer(self.dock_hwnd, TIMER_BAT_CLICK);
        }
    }

    unsafe fn cancel_term_click(&mut self) {
        if self.term_click_pending {
            self.term_click_pending = false;
            KillTimer(self.dock_hwnd, TIMER_TERM_CLICK);
        }
    }

    unsafe fn cancel_stats_click(&mut self) {
        if self.stats_click_pending {
            self.stats_click_pending = false;
            KillTimer(self.dock_hwnd, TIMER_STATS_CLICK);
        }
    }

    unsafe fn cancel_start_click(&mut self) {
        if self.start_click_pending {
            self.start_click_pending = false;
            KillTimer(self.dock_hwnd, TIMER_START_CLICK);
        }
    }

    unsafe fn cancel_winlist_hover(&mut self) {
        if self.winlist_pending_idx.take().is_some() {
            KillTimer(self.dock_hwnd, TIMER_WINLIST_HOVER);
        }
    }

    /// Fast 65ms auto-hide cursor-edge watcher (0% idle CPU, instant macOS-style glide!).
    fn any_popup_open(&self) -> bool {
        self.launcher_open
            || self.tray_open
            || self.power_open
            || self.control_open
            || self.calendar_open
            || self.ai_open
            || self.usage_open
            || self.opt_open
            || self.winlist_open
    }

    fn maybe_clear_popup_cache(&self) {
        if !self.any_popup_open() {
            render::clear_popup_glass_cache();
            unsafe { trim_working_set(); }
        }
    }

    unsafe fn check_auto_hide(&mut self) {
        if self.dock_hidden_for_fullscreen {
            return;
        }
        // If Window Picker was opened by hover, smoothly dismiss it once cursor leaves both popup & icon bridge
        if self.winlist_open && self.winlist_by_hover {
            let mut pt: POINT = std::mem::zeroed();
            GetCursorPos(&mut pt);
            let (wx, wy, ww, _wh) = self.winlist_rect;
            let dock_bot = self.screen_rect.bottom;
            let in_popup_or_bridge = pt.x >= wx - 8
                && pt.x <= wx + ww + 8
                && pt.y >= wy - 6
                && pt.y <= dock_bot;
            if in_popup_or_bridge {
                self.winlist_last_hover = Instant::now();
            } else if self.winlist_last_hover.elapsed().as_millis() > 260 {
                self.close_winlist();
            }
        }
        // Single-window dock preview: keep open smoothly while cursor is over the preview card OR bridge down to dock!
        if self.preview_open && self.preview_from_dock {
            let mut pt: POINT = std::mem::zeroed();
            GetCursorPos(&mut pt);
            let (px, py, pw, _ph) = self.preview_rect;
            let in_preview_or_bridge = pt.x >= px - 10
                && pt.x <= px + pw + 10
                && pt.y >= py - 6
                && pt.y <= self.screen_rect.bottom;
            if in_preview_or_bridge {
                self.preview_last_hover = Instant::now();
            } else if self.preview_last_hover.elapsed().as_millis() > 260 {
                self.close_preview();
            }
        }
        if !self.auto_hide_dock {
            if self.dock_slide_target != 0.0 {
                self.dock_slide_target = 0.0;
                self.start_anim();
            }
            return;
        }
        if self.launcher_open
            || self.tray_open
            || self.power_open
            || self.control_open
            || self.calendar_open
            || self.ai_open
            || self.usage_open
            || self.opt_open
            || self.winlist_open
            || (self.preview_open && self.preview_from_dock)
            || self.menu_open
            || self.drag.is_some()
            || self.ole_drag_active
        {
            self.last_dock_active = Instant::now();
            if self.dock_slide_target != 0.0 {
                self.dock_slide_target = 0.0;
                self.start_anim();
            }
            return;
        }

        let mut pt: POINT = std::mem::zeroed();
        GetCursorPos(&mut pt);
        // Multi-monitor Follow Active Cursor: if cursor hits the bottommost pixel edge of another display,
        // glide the dock cleanly over to that monitor and sync its native DPI!
        if self.monitor_mode == 1 && !self.any_popup_open() && !self.menu_open && self.drag.is_none() {
            let cur_mon = monitor_rect_for_point(pt);
            let same = cur_mon.left == self.screen_rect.left
                && cur_mon.top == self.screen_rect.top
                && cur_mon.right == self.screen_rect.right
                && cur_mon.bottom == self.screen_rect.bottom;
            if !same && pt.y >= cur_mon.bottom - 1 && pt.y <= cur_mon.bottom {
                self.screen_rect = cur_mon;
                self.sync_ui_scale();
                self.recompute_metrics();
                self.last_dock_rect = (0, 0, 0, 0);
                if self.dock_shown {
                    self.redraw_dock();
                    self.sync_dock_window(true);
                }
            }
        }
        // Only reveal a hidden/hiding dock when the cursor touches the very bottommost pixel row of the screen!
        let at_bottom_edge = pt.y >= self.screen_rect.bottom - 1
            && pt.y <= self.screen_rect.bottom
            && pt.x >= self.screen_rect.left
            && pt.x < self.screen_rect.right;

        let sw = self.screen_rect.right - self.screen_rect.left;
        let pill_w_p = scale_px(self.metrics.pill_w);
        let pill_h_p = scale_px(self.metrics.pill_h);
        let margin_p = scale_px(DOCK_BOTTOM_MARGIN);
        let dock_left = self.screen_rect.left + (sw - pill_w_p) / 2 - scale_px(14);
        let dock_right = dock_left + pill_w_p + scale_px(28);
        let dock_top = self.screen_rect.bottom - margin_p - pill_h_p - scale_px(20);
        let cursor_in_bounds = pt.x >= dock_left
            && pt.x <= dock_right
            && pt.y >= dock_top
            && pt.y < self.screen_rect.bottom;

        // Only keep the dock open via hover if it is ALREADY open (never yank a hiding/hidden dock back up!).
        let keep_open = self.dock_slide_target < 0.5 && (cursor_in_bounds || self.cursor_inside);

        // Guard against missed WM_MOUSELEAVE (e.g. after hide or another topmost popup):
        // if cursor is clearly outside the dock bounds or dock is hiding, clear stuck hover cleanly.
        if (!cursor_in_bounds || self.dock_slide_target >= 0.5) && self.cursor_inside {
            let had_hover = self.hover != DockHit::None;
            self.cursor_inside = false;
            self.tracking_mouse = false;
            self.hover = DockHit::None;
            self.cancel_single_preview_hover();
            self.update_hover_targets();
            if had_hover && self.dock_shown {
                self.redraw_dock();
            }
        }

        if at_bottom_edge || keep_open {
            self.last_dock_active = Instant::now();
            if self.dock_slide_target != 0.0 {
                if self.is_fully_hidden() {
                    self.refresh_live_snapshot();
                }
                self.dock_slide_target = 0.0;
                self.start_anim();
            }
        } else if self.last_dock_active.elapsed().as_millis() > 260
            && self.dock_slide_target != 1.0
        {
            self.dock_slide_target = 1.0;
            self.start_anim();
        }
    }

    unsafe fn move_dock_app(&mut self, from_idx: usize, to_idx: usize) {
        if from_idx == to_idx || from_idx >= self.items.len() || to_idx >= self.items.len() {
            return;
        }
        let pinned_len = self.pinned.len();
        if from_idx < pinned_len {
            // Reordering a pinned app (stay within pinned section)
            let target = to_idx.min(pinned_len.saturating_sub(1));
            if from_idx == target {
                return;
            }
            let p_entry = self.pinned.remove(from_idx);
            self.pinned.insert(target, p_entry);
            let it = self.items.remove(from_idx);
            self.items.insert(target, it);
            let sc = self.scales.remove(from_idx);
            self.scales.insert(target, sc);
            let tsc = self.target_scales.remove(from_idx);
            self.target_scales.insert(target, tsc);
            if self.scale_springs.len() == self.items.len() {
                let sp = self.scale_springs.remove(from_idx);
                self.scale_springs.insert(target, sp);
            }
            if let Some(d) = self.drag.as_mut() {
                d.cur_idx = target;
            }
            self.hover = DockHit::App(target);
        } else if to_idx < pinned_len {
            // Dragged an unpinned running app into the pinned zone -> auto-pin at that exact slot!
            let mut it = self.items.remove(from_idx);
            if !it.launch_path.is_empty() {
                apps::remove_from_unpinned_order(&it.key);
                it.pinned = true;
                self.pinned
                    .insert(to_idx, (it.label.clone(), it.launch_path.clone()));
                self.items.insert(to_idx, it);
                let sc = self.scales.remove(from_idx);
                self.scales.insert(to_idx, sc);
                let tsc = self.target_scales.remove(from_idx);
                self.target_scales.insert(to_idx, tsc);
                if self.scale_springs.len() == self.items.len() {
                    let sp = self.scale_springs.remove(from_idx);
                    self.scale_springs.insert(to_idx, sp);
                }
                if let Some(d) = self.drag.as_mut() {
                    d.cur_idx = to_idx;
                }
                self.hover = DockHit::App(to_idx);
            } else {
                self.items.insert(from_idx, it);
            }
        } else {
            // Reordering within unpinned running apps
            let from_rel = from_idx - pinned_len;
            let to_rel = to_idx - pinned_len;
            apps::move_unpinned_order(from_rel, to_rel);
            let it = self.items.remove(from_idx);
            self.items.insert(to_idx, it);
            let sc = self.scales.remove(from_idx);
            self.scales.insert(to_idx, sc);
            let tsc = self.target_scales.remove(from_idx);
            self.target_scales.insert(to_idx, tsc);
            if self.scale_springs.len() == self.items.len() {
                let sp = self.scale_springs.remove(from_idx);
                self.scale_springs.insert(to_idx, sp);
            }
            if let Some(d) = self.drag.as_mut() {
                d.cur_idx = to_idx;
            }
            self.hover = DockHit::App(to_idx);
        }
        self.redraw_dock();
    }

    unsafe fn pin_app_path(&mut self, label: String, path: String) {
        let key = path.to_ascii_lowercase();
        if key.is_empty() {
            return;
        }
        let already = self
            .pinned
            .iter()
            .any(|(_, p)| p.to_ascii_lowercase() == key);
        if !already {
            self.pinned.push((label, path));
            apps::save_pinned(&self.pinned);
        }
        self.last_dock_active = Instant::now();
        self.dock_slide_target = 0.0;
        self.start_anim();
        self.refresh_data();
    }

    fn current_settings(&self) -> DockSettings {
        DockSettings {
            auto_hide_dock: self.auto_hide_dock,
            dock_size_pct: self.dock_size_pct,
            show_pin_tab: self.show_pin_tab,
            custom_calendar: self.custom_calendar,
            clock_24h: self.clock_fmt.use_24h,
            clock_show_seconds: self.clock_fmt.show_seconds,
            clock_show_day: self.clock_fmt.show_day,
            clock_show_year: self.clock_fmt.show_year,
            clock_date_fmt: self.clock_fmt.date_fmt,
            focus_auto_dnd: self.focus_auto_dnd,
            reminder_popups: self.reminder_popups,
            reminder_chime: self.reminder_chime,
            reminder_pos: self.reminder_pos,
            reminder_snooze_mins: self.reminder_snooze_mins,
            floating_media_pill: self.floating_media_pill,
            show_corner_clock: self.show_corner_clock,
            opt_eco_mode: self.opt_eco_mode,
            opt_timer_throttle: self.opt_timer_throttle,
            opt_trim_ram: self.opt_trim_ram,
            opt_auto_restore: self.opt_auto_restore,
            opt_clean_temp: self.opt_clean_temp,
            opt_auto_eco_battery: self.opt_auto_eco_battery,
            opt_auto_boost_fullscreen: self.opt_auto_boost_fullscreen,
            glass_theme: self.glass_theme,
            monitor_mode: self.monitor_mode,
            tray_drives_expanded: self.tray_drives_expanded,
            media_lyrics_mode: self.media_lyrics_mode,
            media_auto_pip: self.media_auto_pip,
            media_speed_max_x10: self.media_speed_max_x10,
            media_ambient_glow: self.media_ambient_glow,
            media_click_focus: self.media_click_focus,
            media_always_show: self.media_always_show,
            media_dock_edge: self.media_dock_edge,
            media_top_x_pct: self.media_top_x_pct,
            media_side_y_pct: self.media_side_y_pct,
        }
    }

    fn save_settings(&self) {
        apps::save_dock_settings(&self.current_settings());
    }

    fn recompute_metrics(&mut self) {
        let sw_logical =
            ((self.screen_rect.right - self.screen_rect.left) as f32 / self.ui_scale).floor() as i32;
        self.metrics = DockMetrics::compute(
            self.items.len(),
            self.sys.battery_pct.is_some(),
            sw_logical,
            clock_w_for_format(self.clock_fmt),
        );
    }

    unsafe fn hide_corner_clock_now(&mut self) {
        if self.corner_clock_shown {
            self.corner_clock_shown = false;
            ShowWindow(self.corner_clock_hwnd, SW_HIDE);
        }
        self.corner_clock_alpha = 0;
        self.corner_clock_last_key = (String::new(), String::new(), None, false, 0, 0);
        self.corner_clock_dib.destroy();
    }

    unsafe fn sync_corner_clock(&mut self, force_topmost: bool) {
        if self.corner_clock_hwnd.is_null() {
            return;
        }
        let want = self.show_corner_clock
            && self.auto_hide_dock
            && !self.dock_hidden_for_fullscreen;
        let t = if want {
            ((self.dock_slide - 0.35) / 0.65).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let alpha = (t * CORNER_CLOCK_MAX_ALPHA as f32).round() as u8;
        if alpha <= 2 {
            self.hide_corner_clock_now();
            return;
        }

        let (lw, lh) = corner_clock_size(self.clock_fmt);
        let cw = scale_px(lw);
        let ch = scale_px(lh);
        let cx = (self.screen_rect.right - cw - scale_px(10)).max(self.screen_rect.left + 4);
        let cy = (self.screen_rect.bottom - ch - scale_px(8)).max(self.screen_rect.top + 4);
        let focus_mmss = if self.focus_timer.running {
            Some(self.focus_timer.format_mmss())
        } else {
            None
        };
        let key = (
            self.sys.time_str.clone(),
            self.sys.date_str.clone(),
            focus_mmss.clone(),
            self.sys.dnd_on,
            cw,
            ch,
        );
        let need_redraw = key != self.corner_clock_last_key || self.corner_clock_dib.bits.is_null();
        if need_redraw {
            self.corner_clock_dib.ensure(cw, ch);
            if self.corner_clock_dib.bits.is_null() {
                return;
            }
            let out =
                std::slice::from_raw_parts_mut(self.corner_clock_dib.bits, (cw * ch * 4) as usize);
            render_corner_clock(
                out,
                lw,
                lh,
                &self.sys.time_str,
                &self.sys.date_str,
                focus_mmss.as_deref(),
                self.sys.dnd_on,
                &self.text,
            );
            self.corner_clock_last_key = key;
        }

        let need_push = need_redraw
            || !self.corner_clock_shown
            || self.corner_clock_alpha != alpha
            || self.corner_clock_pos != (cx, cy);
        if need_push {
            push_dib_alpha(
                self.corner_clock_hwnd,
                &self.corner_clock_dib,
                Some((cx, cy)),
                alpha,
            );
            self.corner_clock_alpha = alpha;
            self.corner_clock_pos = (cx, cy);
        }

        if !self.corner_clock_shown || force_topmost {
            SetWindowPos(
                self.corner_clock_hwnd,
                HWND_TOPMOST,
                cx,
                cy,
                cw,
                ch,
                SWP_NOACTIVATE,
            );
            if !self.corner_clock_shown {
                self.corner_clock_shown = true;
                ShowWindow(self.corner_clock_hwnd, SW_SHOWNOACTIVATE);
            }
        }
    }

    unsafe fn redraw_dock(&mut self) {
        if self.is_fully_hidden() {
            self.sync_dock_window(false);
            self.sync_corner_clock(false);
            return;
        }
        if self.corner_clock_shown && self.dock_slide <= 0.35 {
            self.hide_corner_clock_now();
        }
        let cw = scale_px(self.metrics.canvas_w);
        let ch = scale_px(self.metrics.canvas_h);
        self.dock_dib.ensure(cw, ch);
        if !self.dock_dib.bits.is_null() {
            let out = std::slice::from_raw_parts_mut(self.dock_dib.bits, (cw * ch * 4) as usize);
            let focus_mmss = if self.focus_timer.running {
                Some(self.focus_timer.format_mmss())
            } else {
                None
            };
            let ole_dock_prog = self.ole_drag_app_idx.map(|i| {
                let p = if self.ole_drag_triggered {
                    1.0
                } else {
                    (self.ole_drag_since.elapsed().as_secs_f32() / 0.40).clamp(0.0, 1.0)
                };
                (i, p)
            });
            render_dock(
                out,
                &self.metrics,
                &self.items,
                &mut self.icons,
                &self.scales,
                &self.sys,
                self.hover,
                self.auto_hide_dock,
                self.show_pin_tab,
                self.launcher_open,
                self.tray_open,
                self.power_open,
                self.control_open,
                self.calendar_open,
                self.ai_open,
                self.usage_open,
                focus_mmss.as_deref(),
                self.winlist_open || self.preview_from_dock,
                ole_dock_prog,
                self.ai_lowest_pct,
                self.ai_tooltip_cache.as_deref(),
                &self.dock_audio_ind,
                &self.text,
            );
            let pos = self.dock_origin();
            push_dib(self.dock_hwnd, &self.dock_dib, Some(pos));
            self.last_dock_rect = (pos.0, pos.1, cw, ch);
        }
        self.sync_dock_window(false);
    }

    unsafe fn refresh_live_snapshot(&mut self) {
        let prev_wifi = (self.sys.wifi_on, self.sys.wifi_connected, self.sys.wifi_ssid.clone());
        let prev_bt = (self.sys.bt_on, self.sys.bt_connected);
        let prev_nl = self.sys.night_light;
        let prev_br = self.sys.brightness_pct;
        self.sys = self.telemetry.read_with_format(self.clock_fmt, self.power_open);
        if !self.power_open {
            self.sys.night_light = prev_nl;
            self.sys.brightness_pct = prev_br;
        }
        if self.control_open {
            if self.control_page != ControlPage::SpeedTest {
                self.refresh_control_wireless(false);
            } else {
                self.sys.wifi_on = prev_wifi.0;
                self.sys.wifi_connected = prev_wifi.1;
                self.sys.wifi_ssid = prev_wifi.2;
                self.sys.bt_on = prev_bt.0;
                self.sys.bt_connected = prev_bt.1;
            }
        } else if !self.is_fully_hidden() {
            self.radio_poll_ticks = self.radio_poll_ticks.wrapping_add(1);
            if self.radio_poll_ticks % 3 == 1 {
                if let Some((w_on, b_on)) = sysinfo::read_radio_states() {
                    self.sys.wifi_on = w_on;
                    self.sys.bt_on = b_on;
                } else {
                    self.sys.wifi_on = prev_wifi.0;
                    self.sys.bt_on = prev_bt.0;
                }
                if self.sys.wifi_on {
                    let (wc, ssid) = sysinfo::read_wifi_state();
                    self.sys.wifi_connected = wc;
                    self.sys.wifi_ssid = ssid;
                    if wc {
                        self.sys.wifi_on = true;
                    }
                } else {
                    self.sys.wifi_connected = false;
                    self.sys.wifi_ssid.clear();
                }
                self.sys.bt_connected =
                    self.sys.bt_on && sysinfo::has_any_bluetooth_connected();
            } else {
                self.sys.wifi_on = prev_wifi.0;
                self.sys.wifi_connected = prev_wifi.1;
                self.sys.wifi_ssid = prev_wifi.2;
                self.sys.bt_on = prev_bt.0;
                self.sys.bt_connected = prev_bt.1;
            }
        } else {
            self.sys.wifi_on = prev_wifi.0;
            self.sys.wifi_connected = prev_wifi.1;
            self.sys.wifi_ssid = prev_wifi.2;
            self.sys.bt_on = prev_bt.0;
            self.sys.bt_connected = prev_bt.1;
        }
        if self.drag.is_none() {
            self.items = apps::collect_dock_items(&self.pinned);
        }

        self.recompute_metrics();
        if self.scales.len() != self.items.len() {
            self.scales.resize(self.items.len(), 1.0);
            self.scale_springs.resize(self.items.len(), Spring::icon_mag(1.0));
            self.target_scales.resize(self.items.len(), 1.0);
        }
    }

    unsafe fn refresh_data(&mut self) {
        taskbar::enforce_hidden();
        self.screen_rect = primary_monitor_rect();

        // Advance built-in Focus / Pomodoro timer even if dock is hidden or fullscreen
        let focus_finished = self.focus_timer.tick_1s();
        if focus_finished {
            if let Some(prev_dnd) = self.focus_timer.prev_dnd_before_focus.take() {
                self.sys.dnd_on = sysinfo::set_dnd_state(prev_dnd);
            }
            play_system_chime();
        }

        let own = [
            self.dock_hwnd,
            self.launcher_hwnd,
            self.tray_hwnd,
            self.power_hwnd,
            self.control_hwnd,
            self.calendar_hwnd,
            self.ai_hwnd,
            self.usage_hwnd,
            self.opt_hwnd,
            self.osd_hwnd,
            self.rem_hwnd,
            self.media_hwnd,
            self.corner_clock_hwnd,
            self.winlist_hwnd,
            self.preview_hwnd,
        ];

        // Remember the user's real external foreground window (so Optimizer never throttles the active app!)
        let cur_fg = GetForegroundWindow();
        if !cur_fg.is_null() && !own.contains(&cur_fg) && IsWindowVisible(cur_fg) != 0 {
            self.last_external_fg_hwnd = cur_fg;
            if self.opt_auto_restore && self.optimizer.throttled_count() > 0 {
                let _ = self.optimizer.restore_if_focused(cur_fg);
            }
        }

        // Tick Keep Awake timed countdown (auto-clears SetThreadExecutionState when 15m/1h expires!)
        if self.keep_awake.tick() {
            self.show_osd(OsdKind::KeepAwake { label: "Keep Awake OFF".to_string() }, 1500);
            if self.power_open {
                self.redraw_power(None);
            }
        }

        // Track Today's active foreground app Screen Time (1 Hz, auto-pauses when AFK >= 60s)
        self.screentime.tick_1s(&own);

        let fs = is_fullscreen_active(&self.screen_rect, &own);
        if fs != self.dock_hidden_for_fullscreen {
            self.dock_hidden_for_fullscreen = fs;
            if fs {
                // Smart Auto-Boost in Fullscreen: silently move idle background apps to EcoQoS (no RAM trim!)
                if self.opt_auto_boost_fullscreen && !self.auto_boost_fs_applied {
                    let fg = GetForegroundWindow();
                    let _ = self.optimizer.optimize_all(
                        fg,
                        &OptimizeOptions {
                            eco_mode: true,
                            timer_throttle: self.opt_timer_throttle,
                            trim_ram: false,
                            clean_temp: false,
                        },
                    );
                    self.auto_boost_fs_applied = true;
                }
                self.close_launcher();
                self.close_tray();
                self.close_power();
                self.close_control();
                self.close_calendar();
                self.close_ai();
                self.close_usage();
                self.close_optimizer();
                self.close_winlist();
                self.hide_media_pill_now();
                self.hide_osd_now();
                self.hide_corner_clock_now();
                self.close_reminder_alert();
                self.cancel_vol_click();
                self.cancel_bat_click();
                self.cancel_term_click();
                self.cancel_stats_click();
                self.cancel_start_click();
                self.cancel_winlist_hover();
                self.cursor_inside = false;
                self.tracking_mouse = false;
                self.hover = DockHit::None;
                if self.drag.take().is_some() {
                    ReleaseCapture();
                }
                self.dock_shown = false;
                ShowWindow(self.dock_hwnd, SW_HIDE);
                return;
            } else if self.auto_boost_fs_applied {
                self.auto_boost_fs_applied = false;
                if !self.auto_eco_battery_applied {
                    let _ = self.optimizer.restore_all();
                }
            }
        }
        if fs {
            return;
        }
        // Re-evaluate floating media pill visibility (minimized/background-only + 4s pause grace)
        self.sync_media_pill_visibility();
        self.sync_peek_timer();

        // Check timed reminders on 1 Hz poll (even while auto-hidden so alarms never miss!)
        if self.reminder_popups && !self.rem_open {
            let (ty, tm, td, _, hh, mm, _) = sysinfo::read_local_datetime();
            let today = Ymd { year: ty, month: tm, day: td };
            if let Some(due_item) = self.calendar_notes.take_due_reminder(today, hh as u8, mm as u8) {
                self.open_reminder_alert(due_item);
            }
        }

        // Zero-network local AI quota reset celebration check (reads cached reset timestamps only!)
        if self.ai_cfg.any_enabled() {
            let now_u = aimonitor::now_unix_secs();
            let mut reset_msg: Option<String> = None;
            for p in AiProvider::ALL {
                if !self.ai_cfg.enabled[p.idx()] || self.ai_cfg.collapsed[p.idx()] {
                    continue;
                }
                let q = &self.ai_quotas[p.idx()];
                if !q.connected {
                    continue;
                }
                let pid = p.idx() as u8;
                for bar in &q.bars {
                    if let (Some(ts), Some(rem)) = (bar.reset_at_unix, bar.rem_pct) {
                        if rem < 95.0 && now_u >= ts && now_u <= ts.saturating_add(60) {
                            let already = self
                                .ai_reset_notified
                                .iter()
                                .any(|(pi, lbl, t)| *pi == pid && *t == ts && lbl == &bar.label);
                            if !already {
                                if self.ai_reset_notified.len() >= 16 {
                                    self.ai_reset_notified.remove(0);
                                }
                                self.ai_reset_notified.push((pid, bar.label.clone(), ts));
                                let tag = match p {
                                    AiProvider::Codex => "Codex",
                                    AiProvider::Antigravity => "AGY",
                                    AiProvider::Claude => "Claude",
                                    AiProvider::Grok => "Grok",
                                };
                                reset_msg = Some(format!("{tag} · {} reset!", bar.label));
                                break;
                            }
                        }
                    }
                }
                if reset_msg.is_some() {
                    break;
                }
            }
            if let Some(label) = reset_msg {
                self.show_osd(OsdKind::AiQuota { label, low: false }, 2600);
            }
        }

        // True zero-work idle sleep while auto-hidden off-screen with no popups open!
        // When Corner Clock is enabled, refresh ONLY the local clock strings (GetLocalTime, ~0.002 ms;
        // skips pixel rasterization completely until the displayed minute/second actually changes!).
        if self.is_fully_hidden() && !self.any_popup_open() {
            self.check_auto_hide();
            if self.show_corner_clock && self.auto_hide_dock && !self.dock_hidden_for_fullscreen {
                let (t_str, d_str) = sysinfo::read_clock_strings(self.clock_fmt);
                self.sys.time_str = t_str;
                self.sys.date_str = d_str;
                self.sync_corner_clock(false);
            } else if self.corner_clock_shown {
                self.hide_corner_clock_now();
            }
            return;
        }

        self.refresh_live_snapshot();

        // Detect AC Charger plugged/unplugged for automatic Dynamic-Island OSD alert!
        if self.osd.initialized {
            if self.sys.battery_pct.is_some() && self.sys.charging != self.osd.last_charging {
                let pct = self.sys.battery_pct.unwrap_or(100);
                self.show_osd(
                    OsdKind::Charging {
                        plugged: self.sys.charging,
                        pct,
                    },
                    1800,
                );
            }
            self.osd.last_charging = self.sys.charging;
            self.osd.last_vol = (self.sys.volume_pct, self.sys.muted);
        } else {
            self.osd.initialized = true;
            self.osd.last_charging = self.sys.charging;
            self.osd.last_vol = (self.sys.volume_pct, self.sys.muted);
        }

        // Smart Auto-Eco on Battery: quietly Eco-throttles idle background apps when unplugged, restores on AC
        if self.opt_auto_eco_battery && self.sys.battery_pct.is_some() {
            if !self.sys.charging && !self.auto_eco_battery_applied {
                let _ = self.optimizer.optimize_all(
                    self.last_external_fg_hwnd,
                    &OptimizeOptions {
                        eco_mode: true,
                        timer_throttle: self.opt_timer_throttle,
                        trim_ram: false,
                        clean_temp: false,
                    },
                );
                self.auto_eco_battery_applied = true;
            } else if self.sys.charging && self.auto_eco_battery_applied {
                self.auto_eco_battery_applied = false;
                if !self.auto_boost_fs_applied {
                    let _ = self.optimizer.restore_all();
                }
            }
        }

        // Check auto-hide cursor state cleanly
        self.check_auto_hide();

        // Refresh live dock audio-playing & active-microphone privacy indicators at 0.5 Hz (only while dock is visible!)
        if (self.dock_shown || !self.is_fully_hidden()) && (self.radio_poll_ticks & 1 == 0) {
            self.dock_audio_ind = audio_mixer::read_dock_audio_indicators();
        }

        // Only redraw if currently visible (skip drawing while fully hidden!)
        if self.dock_shown || !self.is_fully_hidden() {
            self.redraw_dock();
        }
        if self.power_open {
            self.redraw_power(None);
        }
        if self.control_open {
            if self.control_page == ControlPage::Wifi {
                self.net_speed = self.net_meter.sample();
            } else if self.control_page == ControlPage::Audio && self.audio_drag_app_idx.is_none() {
                self.audio_mixer = audio_mixer::read_audio_mixer_snapshot();
            }
            self.redraw_control(None);
            if self.control_page == ControlPage::Main {
                self.refresh_media_async();
            }
        }
        if self.calendar_open {
            self.redraw_calendar(None);
        }
        if self.usage_open {
            self.redraw_usage(None);
        }
        if self.opt_open {
            self.net_speed = self.net_meter.sample();
            self.refresh_optimizer_data();
            self.redraw_optimizer(None);
        }
        if self.winlist_open {
            if let Some(item) = self.items.iter().find(|it| it.key == self.winlist_app_key).cloned() {
                let fresh = apps::collect_window_entries(&item);
                if fresh.is_empty() {
                    self.close_winlist();
                } else {
                    let old_len = self.winlist_entries.len();
                    self.winlist_entries = fresh;
                    if old_len != self.winlist_entries.len() {
                        if let Some(idx) = self.items.iter().position(|it| it.key == self.winlist_app_key) {
                            self.reposition_and_redraw_winlist(idx);
                        }
                    } else {
                        self.redraw_winlist(None);
                    }
                }
            } else {
                self.close_winlist();
            }
        }
    }

    unsafe fn sync_peek_timer(&mut self) {
        let want_ms = if self.auto_hide_dock
            || (self.winlist_open && self.winlist_by_hover)
            || (self.preview_open && self.preview_from_dock)
        {
            65
        } else if self.floating_media_pill && (self.media.playing || self.media_pill_shown) {
            280
        } else {
            0
        };
        if want_ms != self.peek_timer_ms {
            self.peek_timer_ms = want_ms;
            if want_ms == 0 {
                KillTimer(self.dock_hwnd, TIMER_PEEK);
            } else {
                SetTimer(self.dock_hwnd, TIMER_PEEK, want_ms, None);
            }
        }
    }

    unsafe fn on_power_broadcast(&mut self) {
        // Always check AC charger state even when the dock is auto-hidden so Charging OSD still triggers!
        let snap = self.telemetry.read_with_format(self.clock_fmt, false);
        if self.osd.initialized
            && snap.battery_pct.is_some()
            && snap.charging != self.osd.last_charging
        {
            let pct = snap.battery_pct.unwrap_or(100);
            self.osd.last_charging = snap.charging;
            self.sys.charging = snap.charging;
            self.sys.battery_pct = snap.battery_pct;
            self.show_osd(
                OsdKind::Charging {
                    plugged: snap.charging,
                    pct,
                },
                1800,
            );
        }
        self.refresh_data();
    }

    unsafe fn handle_display_change(&mut self) {
        self.close_launcher();
        self.close_tray();
        self.close_power();
        self.close_control();
        self.close_calendar();
        self.close_ai();
        self.close_usage();
        self.close_optimizer();
        self.close_winlist();
        self.screen_rect = resolve_target_monitor_rect(self.monitor_mode);
        self.sync_ui_scale();
        self.recompute_metrics();
        self.last_dock_rect = (0, 0, 0, 0);
        if !self.is_fully_hidden() {
            self.redraw_dock();
            self.sync_dock_window(true);
        }
        if self.corner_clock_shown || (self.show_corner_clock && self.is_fully_hidden()) {
            self.sync_corner_clock(true);
        }
        if self.media_pill_shown {
            self.redraw_media_pill();
            SetWindowPos(
                self.media_hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
        if self.rem_open {
            self.redraw_reminder();
            SetWindowPos(
                self.rem_hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
        if self.osd_shown {
            if let Some(kind) = self.osd.kind.clone() {
                let ow = scale_px(OSD_W);
                let oh = scale_px(OSD_H);
                self.osd_dib.ensure(ow, oh);
                if !self.osd_dib.bits.is_null() {
                    let out =
                        std::slice::from_raw_parts_mut(self.osd_dib.bits, (ow * oh * 4) as usize);
                    render_osd_popup(out, &kind, &self.text);
                }
                self.sync_osd_window();
                SetWindowPos(
                    self.osd_hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }

    unsafe fn update_hover_targets(&mut self) {
        let slot_stride = render::SLOT_W + render::SLOT_GAP;
        for (i, t) in self.target_scales.iter_mut().enumerate() {
            if self.cursor_inside {
                let cx = self.metrics.app_center_x(i);
                let dist_slots = (self.cursor_x - cx) / slot_stride;
                // Only magnify when cursor is over the apps strip
                let apps_end = self.metrics.apps_start_x
                    + (self.items.len() as f32) * slot_stride
                    - render::SLOT_GAP;
                if self.cursor_x >= self.metrics.apps_start_x - 10.0
                    && self.cursor_x <= apps_end + 10.0
                {
                    *t = magnify_scale(dist_slots);
                } else {
                    *t = 1.0;
                }
            } else {
                *t = 1.0;
            }
        }
        self.start_anim();
    }

    unsafe fn start_anim(&mut self) {
        if !self.animating {
            self.animating = true;
            self.last_anim = Instant::now();
            SetTimer(self.dock_hwnd, TIMER_ANIM, 16, None);
        }
    }

    unsafe fn step_anim(&mut self) -> Option<HWND> {
        let mut bring_hwnd: Option<HWND> = None;
        let dt = self.last_anim.elapsed().as_secs_f32().clamp(0.004, 0.05);
        self.last_anim = Instant::now();

        let mut settled = true;
        let mut scales_changed = false;
        if self.scale_springs.len() != self.scales.len() {
            self.scale_springs = self.scales.iter().map(|&s| Spring::icon_mag(s)).collect();
        }
        for ((s, sp), &t) in self
            .scales
            .iter_mut()
            .zip(self.scale_springs.iter_mut())
            .zip(self.target_scales.iter())
        {
            sp.set_target(t);
            if sp.step(dt) {
                *s = sp.pos.clamp(0.78, 1.45);
                scales_changed = true;
            }
            if !sp.is_settled() {
                settled = false;
            }
        }

        let mut slide_changed = false;
        self.dock_slide_spring.set_target(self.dock_slide_target);
        if self.dock_slide_spring.step(dt) {
            self.dock_slide = self.dock_slide_spring.pos.clamp(-0.08, 1.0);
            slide_changed = true;
        }
        if !self.dock_slide_spring.is_settled() {
            settled = false;
        }

        // Smooth GPU-composited spring slide + alpha fade-in for the active popup (zero pixel redraw!)
        if self.popup_anim_kind != PopupAnimKind::None {
            let _ = self.popup_spring.step(dt);
            let t = self.popup_spring.pos;
            let offset_y = ((1.0 - t) * scale_px(14) as f32).round() as i32;
            let alpha = (t.clamp(0.0, 1.0) * 255.0).round() as u8;
            let pos = Some((self.popup_anim_pos.0, self.popup_anim_pos.1 + offset_y));
            match self.popup_anim_kind {
                PopupAnimKind::Launcher if self.launcher_open => {
                    push_dib_alpha(self.launcher_hwnd, &self.launcher_dib, pos, alpha);
                }
                PopupAnimKind::Tray if self.tray_open => {
                    push_dib_alpha(self.tray_hwnd, &self.tray_dib, pos, alpha);
                }
                PopupAnimKind::Power if self.power_open => {
                    push_dib_alpha(self.power_hwnd, &self.power_dib, pos, alpha);
                }
                PopupAnimKind::Control if self.control_open => {
                    push_dib_alpha(self.control_hwnd, &self.control_dib, pos, alpha);
                }
                PopupAnimKind::Calendar if self.calendar_open => {
                    push_dib_alpha(self.calendar_hwnd, &self.calendar_dib, pos, alpha);
                }
                PopupAnimKind::Ai if self.ai_open => {
                    push_dib_alpha(self.ai_hwnd, &self.ai_dib, pos, alpha);
                }
                PopupAnimKind::Usage if self.usage_open => {
                    push_dib_alpha(self.usage_hwnd, &self.usage_dib, pos, alpha);
                }
                PopupAnimKind::Optimizer if self.opt_open => {
                    push_dib_alpha(self.opt_hwnd, &self.opt_dib, pos, alpha);
                }
                PopupAnimKind::WinList if self.winlist_open => {
                    push_dib_alpha(self.winlist_hwnd, &self.winlist_dib, pos, alpha);
                }
                _ => {
                    self.popup_anim_kind = PopupAnimKind::None;
                }
            }
            if self.popup_spring.is_settled() {
                self.popup_anim_kind = PopupAnimKind::None;
            } else {
                settled = false;
            }
        }

        // Dynamic-Island Floating OSD pill spring animation + zero-CPU stationary hold + DIB/cache free!
        if self.osd.active {
            let (still_active, moved, just_finished) = self.osd.step(dt);
            if just_finished {
                self.hide_osd_now();
            } else if still_active {
                if moved {
                    self.sync_osd_window();
                }
                if !self.osd.spring.is_settled() {
                    settled = false;
                } else if self.osd.spring.target > 0.5 {
                    // Spring settled on screen: arm one-shot hide timer instead of spinning 60 Hz TIMER_ANIM!
                    let rem_ms = self
                        .osd
                        .expires_at
                        .saturating_duration_since(Instant::now())
                        .as_millis()
                        .clamp(16, 10_000) as u32;
                    SetTimer(self.dock_hwnd, TIMER_OSD_HIDE, rem_ms, None);
                }
            }
        }

        // Floating Liquid-Glass Reminder Alarm popup spring reveal
        if self.rem_open && !self.rem_spring.is_settled() {
            self.rem_spring.step(dt);
            self.sync_reminder_window();
            if !self.rem_spring.is_settled() {
                settled = false;
            }
        }

        // Isle-style Dynamic-Island Floating Top Media Pill (slide reveal + compact<->expanded morph)
        if self.media_pill_shown {
            let rev_moved = self.media_reveal_spring.step(dt);
            let exp_moved = self.media_expand_spring.step(dt);
            if self.media_reveal_spring.target < 0.5
                && self.media_reveal_spring.pos <= 0.02
                && self.media_reveal_spring.is_settled()
            {
                self.hide_media_pill_now();
            } else if exp_moved {
                self.redraw_media_pill();
            } else if rev_moved {
                self.sync_media_pill_window();
            }
            if self.media_pill_shown
                && (!self.media_reveal_spring.is_settled()
                    || !self.media_expand_spring.is_settled())
            {
                settled = false;
            }
        }

        // Spring-loaded OLE drag-and-drop smooth 60 FPS progress bar + motionless hold trigger!
        let mut ole_redraw_dock = false;
        if self.ole_drag_active {
            let lbtn = (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0;
            let rbtn = (GetAsyncKeyState(VK_RBUTTON as i32) as u16 & 0x8000) != 0;
            if !lbtn && !rbtn {
                // Safety net: clear stale drag state if mouse buttons were released outside
                self.ole_drag_active = false;
                self.ole_drag_pinnable = false;
                self.ole_drag_app_idx = None;
                self.ole_drag_win_idx = None;
                self.ole_drag_triggered = false;
                ole_redraw_dock = true;
            } else if let Some(idx) = self.ole_drag_app_idx {
                if !self.ole_drag_triggered {
                    ole_redraw_dock = true;
                    if self.ole_drag_since.elapsed().as_millis() >= 400 {
                        self.ole_drag_triggered = true;
                        if let Some(item) = self.items.get(idx).cloned() {
                            if item.hwnds.len() >= 2 {
                                self.open_winlist(idx, true);
                            } else if let Some(&h) = item.hwnds.first() {
                                bring_hwnd = Some(h);
                            }
                        }
                    } else {
                        settled = false;
                    }
                }
            } else if let Some(ridx) = self.ole_drag_win_idx {
                if self.winlist_open && !self.ole_drag_triggered {
                    self.redraw_winlist(None);
                    if self.ole_drag_since.elapsed().as_millis() >= 350 {
                        self.ole_drag_triggered = true;
                        if let Some(entry) = self.winlist_entries.get(ridx).cloned() {
                            self.ole_drag_active = false;
                            self.ole_drag_win_idx = None;
                            self.close_winlist();
                            bring_hwnd = Some(entry.hwnd);
                        }
                    } else {
                        settled = false;
                    }
                }
            }
        }

        if self.is_fully_hidden() {
            self.sync_dock_window(false);
        } else if !self.dock_shown
            || scales_changed
            || ole_redraw_dock
            || self.dock_dib.dc.is_null()
            || self.dock_dib.w != scale_px(self.metrics.canvas_w)
            || self.dock_dib.h != scale_px(self.metrics.canvas_h)
        {
            self.redraw_dock();
        } else if slide_changed {
            // Pure slide glide: move existing layered surface on GPU compositor with zero pixel redraw!
            self.sync_dock_window(false);
        }
        if slide_changed || self.corner_clock_shown || (self.show_corner_clock && self.auto_hide_dock && self.dock_slide > 0.35) {
            self.sync_corner_clock(false);
        }

        if settled {
            self.animating = false;
            KillTimer(self.dock_hwnd, TIMER_ANIM);
        }
        bring_hwnd
    }

    unsafe fn force_foreground(hwnd: HWND) {
        if SetForegroundWindow(hwnd) == 0 {
            // Reliable fallback when Windows ForegroundLockTimeout blocks activation from another thread
            let fg = GetForegroundWindow();
            if !fg.is_null() && fg != hwnd {
                let fg_tid = GetWindowThreadProcessId(fg, null_mut());
                let cur_tid = GetCurrentThreadId();
                if fg_tid != 0 && fg_tid != cur_tid {
                    let attached = AttachThreadInput(cur_tid, fg_tid, 1) != 0;
                    let _ = BringWindowToTop(hwnd);
                    let _ = SetForegroundWindow(hwnd);
                    if attached {
                        AttachThreadInput(cur_tid, fg_tid, 0);
                    }
                }
            }
        }
    }

    unsafe fn activate_popup_window(&mut self, hwnd: HWND) {
        self.popup_opened_at = Instant::now();
        ShowWindow(hwnd, SW_SHOW);
        Self::force_foreground(hwnd);
    }

    fn should_ignore_spurious_deactivate(&self, hwnd: HWND, new_active: HWND) -> bool {
        // Switching to another Lucent popup should always close the previous one immediately.
        if !new_active.is_null()
            && (new_active == self.launcher_hwnd
                || new_active == self.tray_hwnd
                || new_active == self.power_hwnd
                || new_active == self.control_hwnd
                || new_active == self.calendar_hwnd
                || new_active == self.ai_hwnd
                || new_active == self.usage_hwnd
                || new_active == self.opt_hwnd
                || new_active == self.winlist_hwnd)
        {
            return false;
        }
        // If user actually clicked another window or pressed Alt+Tab / Win key, dismiss immediately!
        let lbtn = unsafe { (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0 };
        let rbtn = unsafe { (GetAsyncKeyState(VK_RBUTTON as i32) as u16 & 0x8000) != 0 };
        if lbtn || rbtn {
            return false;
        }
        let win_switch_key = unsafe {
            ((GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0)
                || ((GetAsyncKeyState(VK_TAB as i32) as u16 & 0x8000) != 0)
                || ((GetAsyncKeyState(VK_LWIN as i32) as u16 & 0x8000) != 0)
                || ((GetAsyncKeyState(VK_RWIN as i32) as u16 & 0x8000) != 0)
        };
        if win_switch_key {
            return false;
        }

        let in_open_grace = self.popup_opened_at.elapsed().as_millis() < 220;
        // While `agy usage --json` is actively spawning/fetching, background CLI / helper / IPC
        // activity can briefly send a spurious WA_INACTIVE with no user click or Alt+Tab.
        let ai_cli_fetching = hwnd == self.ai_hwnd
            && self.ai_quotas[AiProvider::Antigravity.idx()].loading;
        // Note: Win32 passes lparam == NULL for cross-process activation, so inspect GetForegroundWindow()
        // to distinguish a real click on another visible app from a hidden background helper window!
        let fg = unsafe { GetForegroundWindow() };
        let hidden_fg = fg.is_null() || (fg != hwnd && unsafe { IsWindowVisible(fg) == 0 });

        if !in_open_grace && !ai_cli_fetching && !hidden_fg {
            return false;
        }
        unsafe {
            Self::force_foreground(hwnd);
        }
        true
    }

    unsafe fn start_popup_spring(&mut self, kind: PopupAnimKind, target_pos: (i32, i32)) {
        self.popup_anim_kind = kind;
        self.popup_anim_pos = target_pos;
        self.popup_spring = Spring::popup(0.18);
        self.popup_spring.set_target(1.0);
        // Push initial translucent/offset frame BEFORE ShowWindow to eliminate the 1-frame opaque flash!
        let t = self.popup_spring.pos;
        let offset_y = ((1.0 - t) * scale_px(14) as f32).round() as i32;
        let alpha = (t.clamp(0.0, 1.0) * 255.0).round() as u8;
        let pos = Some((target_pos.0, target_pos.1 + offset_y));
        match kind {
            PopupAnimKind::Launcher => push_dib_alpha(self.launcher_hwnd, &self.launcher_dib, pos, alpha),
            PopupAnimKind::Tray => push_dib_alpha(self.tray_hwnd, &self.tray_dib, pos, alpha),
            PopupAnimKind::Power => push_dib_alpha(self.power_hwnd, &self.power_dib, pos, alpha),
            PopupAnimKind::Control => push_dib_alpha(self.control_hwnd, &self.control_dib, pos, alpha),
            PopupAnimKind::Calendar => push_dib_alpha(self.calendar_hwnd, &self.calendar_dib, pos, alpha),
            PopupAnimKind::Ai => push_dib_alpha(self.ai_hwnd, &self.ai_dib, pos, alpha),
            PopupAnimKind::Usage => push_dib_alpha(self.usage_hwnd, &self.usage_dib, pos, alpha),
            PopupAnimKind::Optimizer => push_dib_alpha(self.opt_hwnd, &self.opt_dib, pos, alpha),
            PopupAnimKind::WinList => push_dib_alpha(self.winlist_hwnd, &self.winlist_dib, pos, alpha),
            PopupAnimKind::None => {}
        }
        self.start_anim();
    }

    unsafe fn hide_osd_now(&mut self) {
        KillTimer(self.dock_hwnd, TIMER_OSD_HIDE);
        self.osd.active = false;
        self.osd.kind = None;
        self.osd.spring.snap(0.0);
        if self.osd_shown {
            self.osd_shown = false;
            ShowWindow(self.osd_hwnd, SW_HIDE);
        }
        self.osd_dib.destroy();
        render::clear_osd_glass_cache();
    }

    unsafe fn show_osd(&mut self, kind: OsdKind, duration_ms: u64) {
        if self.dock_hidden_for_fullscreen {
            return;
        }
        KillTimer(self.dock_hwnd, TIMER_OSD_HIDE);
        let same_content = self.osd_shown && self.osd.kind.as_ref() == Some(&kind);
        if !same_content {
            let ow = scale_px(OSD_W);
            let oh = scale_px(OSD_H);
            self.osd_dib.ensure(ow, oh);
            if self.osd_dib.bits.is_null() {
                return;
            }
            let out = std::slice::from_raw_parts_mut(self.osd_dib.bits, (ow * oh * 4) as usize);
            render_osd_popup(out, &kind, &self.text);
        }
        self.osd.show(kind, duration_ms);
        if !same_content || !self.osd.spring.is_settled() {
            self.sync_osd_window();
        }
        if !self.osd_shown {
            self.osd_shown = true;
            SetWindowPos(
                self.osd_hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            ShowWindow(self.osd_hwnd, SW_SHOWNOACTIVATE);
        }
        self.start_anim();
    }

    unsafe fn sync_osd_window(&mut self) {
        let ow = scale_px(OSD_W);
        let oh = scale_px(OSD_H);
        let sw = self.screen_rect.right - self.screen_rect.left;
        let ox = self.screen_rect.left + (sw - ow) / 2;
        let base_y = if !self.is_fully_hidden() && self.dock_shown {
            let (_, dy) = self.dock_origin();
            (dy + scale_px(self.metrics.pill_y) - oh - scale_px(12)).max(self.screen_rect.top + 8)
        } else {
            self.screen_rect.bottom - oh - scale_px(26)
        };
        let t = self.osd.spring.pos;
        let slide = ((1.0 - t) * scale_px(18) as f32).round() as i32;
        let alpha = (t.clamp(0.0, 1.0) * 255.0).round() as u8;
        push_dib_alpha(self.osd_hwnd, &self.osd_dib, Some((ox, base_y + slide)), alpha);
    }

    unsafe fn open_reminder_alert(&mut self, item: ReminderItem) {
        if self.dock_hidden_for_fullscreen {
            return;
        }
        self.rem_item = Some(item);
        self.rem_open = true;
        self.rem_hover = ReminderPopupHit::None;
        self.tracking_rem_mouse = false;
        self.rem_spring = Spring::osd(0.0);
        self.rem_spring.set_target(1.0);
        self.redraw_reminder();
        SetWindowPos(
            self.rem_hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        ShowWindow(self.rem_hwnd, SW_SHOWNOACTIVATE);
        if self.reminder_chime {
            play_system_chime();
        }
        self.start_anim();
    }

    unsafe fn redraw_reminder(&mut self) {
        let Some(ref item) = self.rem_item else {
            return;
        };
        let rw = scale_px(REM_W);
        let rh = scale_px(REM_H);
        self.rem_dib.ensure(rw, rh);
        if self.rem_dib.bits.is_null() {
            return;
        }
        let out = std::slice::from_raw_parts_mut(self.rem_dib.bits, (rw * rh * 4) as usize);
        render_reminder_popup(
            out,
            item,
            self.clock_fmt.use_24h,
            self.reminder_snooze_mins,
            self.rem_hover,
            &self.text,
        );
        self.sync_reminder_window();
    }

    unsafe fn sync_reminder_window(&mut self) {
        if !self.rem_open || self.rem_dib.bits.is_null() {
            return;
        }
        let rw = scale_px(REM_W);
        let rh = scale_px(REM_H);
        let sw = self.screen_rect.right - self.screen_rect.left;
        let t = self.rem_spring.pos;
        let slide = ((1.0 - t) * scale_px(20) as f32).round() as i32;
        let (rx, ry) = match self.reminder_pos {
            1 => {
                // Bottom Right
                let x = self.screen_rect.right - rw - scale_px(18);
                let y = self.screen_rect.bottom - rh - scale_px(24) + slide;
                (x, y)
            }
            2 => {
                // Above Dock
                let x = self.screen_rect.left + (sw - rw) / 2;
                let base_y = if !self.is_fully_hidden() && self.dock_shown {
                    let (_, dy) = self.dock_origin();
                    (dy + scale_px(self.metrics.pill_y) - rh - scale_px(14))
                        .max(self.screen_rect.top + 8)
                } else {
                    self.screen_rect.bottom - rh - scale_px(26)
                };
                (x, base_y + slide)
            }
            _ => {
                // Top Center (default) — step cleanly below Floating Media Pill if visible
                let x = self.screen_rect.left + (sw - rw) / 2;
                let extra_top = if self.media_pill_shown { scale_px(50) } else { 0 };
                let y = self.screen_rect.top + scale_px(18) + extra_top - slide;
                (x, y)
            }
        };
        let alpha = (t.clamp(0.0, 1.0) * 255.0).round() as u8;
        push_dib_alpha(self.rem_hwnd, &self.rem_dib, Some((rx, ry)), alpha);
    }

    unsafe fn close_reminder_alert(&mut self) {
        if !self.rem_open {
            return;
        }
        self.rem_open = false;
        self.rem_item = None;
        self.rem_hover = ReminderPopupHit::None;
        self.tracking_rem_mouse = false;
        ShowWindow(self.rem_hwnd, SW_HIDE);
        // Free alarm DIB immediately on dismiss -> 0 MB retained RAM!
        self.rem_dib.destroy();
    }

    unsafe fn show_media_pill(&mut self) {
        if !self.floating_media_pill || self.dock_hidden_for_fullscreen || !self.media.has_session {
            return;
        }
        let was_shown = self.media_pill_shown;
        self.media_pill_shown = true;
        self.media_reveal_spring.set_target(1.0);
        if !was_shown {
            self.media_reveal_spring.snap(0.0);
            self.media_reveal_spring.set_target(1.0);
            self.media_expand_spring.snap(0.0);
            self.media_pill_hovered = false;
            self.media_pill_hover = MediaPillHit::None;
            self.tracking_media_mouse = false;
        }
        self.redraw_media_pill();
        if !was_shown {
            SetWindowPos(
                self.media_hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            ShowWindow(self.media_hwnd, SW_SHOWNOACTIVATE);
        }
        if self.media.playing {
            SetTimer(self.dock_hwnd, TIMER_MEDIA_EQ, 160, None);
        } else {
            KillTimer(self.dock_hwnd, TIMER_MEDIA_EQ);
        }
        self.sync_peek_timer();
        self.start_anim();
    }

    fn media_speed_max_f32(&self) -> f32 {
        (self.media_speed_max_x10 as f32 / 10.0).clamp(2.0, 5.0)
    }

    fn current_media_subtitle(&self) -> (Option<&str>, bool) {
        if self.media_lyrics_mode != 0 {
            if let Some(ref lyr) = self.media_lyrics {
                let pos_ms = self
                    .media_seek_drag_ms
                    .unwrap_or_else(|| self.media.live_position_ms());
                if let Some(line) = lyr.line_at(pos_ms) {
                    return (Some(line), false);
                }
            }
        }
        // Video [CC] captions now render live & auto-fitted inside the Custom PiP window itself
        // (Media Pill keeps Live Synced Lyrics only for music tracks so it stays clean!)
        (None, false)
    }

    fn media_pill_view(&self) -> MediaPillView<'_> {
        let (subtitle_line, _) = self.current_media_subtitle();
        let bridge_ok = media_bridge::is_connected_fresh();
        MediaPillView {
            drawer: self.media_drawer,
            subtitle_line,
            speed_rate: self.media_speed_rate,
            speed_max: self.media_speed_max_f32(),
            speed_dragging: self.media_speed_dragging,
            lyrics_mode: self.media_lyrics_mode,
            auto_pip: self.media_auto_pip,
            ambient_glow: self.media_ambient_glow,
            click_focus: self.media_click_focus,
            always_show: self.media_always_show,
            bridge_connected: bridge_ok,
            pip_active: bridge_ok && self.media_bridge.pip_active,
            dock_edge: self.media_dock_edge,
        }
    }

    unsafe fn set_media_drawer(&mut self, next: MediaDrawerMode) {
        if self.media_drawer == next {
            return;
        }
        self.media_drawer = next;
        if next != MediaDrawerMode::Closed {
            self.media_bridge = media_bridge::snapshot();
            self.media_expand_spring.snap(1.0);
            self.media_drawer_mouse_was_down = GetAsyncKeyState(VK_LBUTTON as i32) < 0
                || GetAsyncKeyState(VK_RBUTTON as i32) < 0;
            SetTimer(self.dock_hwnd, TIMER_MEDIA_DISMISS, 35, None);
        } else {
            KillTimer(self.dock_hwnd, TIMER_MEDIA_DISMISS);
            if !self.media_pill_hovered {
                self.media_expand_spring.set_target(0.0);
                self.start_anim();
            }
        }
        render::clear_media_glass_cache();
        if self.media_pill_shown {
            self.redraw_media_pill();
        }
    }

    unsafe fn apply_media_speed(&mut self, rate: f32) {
        let max_s = self.media_speed_max_f32();
        let clamped = ((rate * 20.0).round() / 20.0).clamp(0.5, max_s);
        self.media_speed_rate = clamped;
        if media_bridge::is_connected_fresh() {
            media_bridge::queue_command(media_bridge::BridgeCmd::SetRate(clamped));
        }
        self.trigger_media_action(MediaAction::SetPlaybackRate(clamped as f64));
        self.redraw_media_pill();
    }

    unsafe fn maybe_fetch_lyrics_for_current(&mut self) {
        if self.media_lyrics_mode == 0 || !self.media.has_session || self.media.title.is_empty() {
            self.media_lyrics = None;
            self.media_lyrics_key.clear();
            return;
        }
        let key = format!("{}|{}", self.media.title, self.media.artist);
        if key == self.media_lyrics_key {
            return;
        }
        if self.media_lyrics_mode == 1
            && !lyrics::looks_like_song(
                &self.media.source_app,
                &self.media.title,
                &self.media.artist,
                self.media.duration_ms,
            )
        {
            self.media_lyrics = None;
            self.media_lyrics_key = key;
            return;
        }
        self.media_lyrics = None;
        self.media_lyrics_key = key;
        self.media_lyrics_gen = self.media_lyrics_gen.wrapping_add(1).max(1);
        let gen = self.media_lyrics_gen;
        let title = self.media.title.clone();
        let artist = self.media.artist.clone();
        let dur_ms = self.media.duration_ms;
        let dock_raw = self.dock_hwnd as isize;
        let _ = std::thread::Builder::new()
            .name("lucent-lyrics".into())
            .spawn(move || {
                let fetched = lyrics::fetch_lyrics(&title, &artist, dur_ms);
                let ptr = match fetched {
                    Some(l) => Box::into_raw(Box::new(l)) as isize,
                    None => 0isize,
                };
                unsafe {
                    PostMessageW(dock_raw as HWND, WM_LYRICS_READY, gen, ptr);
                }
            });
    }

    unsafe fn hide_media_pill_now(&mut self) {
        if self.media_seek_drag_ms.take().is_some()
            || self.media_speed_dragging
            || self.media_pos_drag_start.take().is_some()
            || self.media_pos_dragging
        {
            self.media_speed_dragging = false;
            self.media_pos_dragging = false;
            ReleaseCapture();
        }
        self.media_drawer = MediaDrawerMode::Closed;
        KillTimer(self.dock_hwnd, TIMER_MEDIA_DISMISS);
        if self.media_pill_shown {
            self.media_pill_shown = false;
            ShowWindow(self.media_hwnd, SW_HIDE);
        }
        KillTimer(self.dock_hwnd, TIMER_MEDIA_EQ);
        self.media_pill_hovered = false;
        self.media_pill_hover = MediaPillHit::None;
        self.tracking_media_mouse = false;
        self.media_reveal_spring.snap(0.0);
        self.media_expand_spring.snap(0.0);
        self.media_dib.destroy();
        self.corner_clock_dib.destroy();
        render::clear_media_glass_cache();
        self.sync_peek_timer();
    }

    unsafe fn redraw_media_pill(&mut self) {
        if !self.media_pill_shown {
            return;
        }
        let has_sub = self.current_media_subtitle().0.is_some();
        let mw = scale_px(MEDIA_W);
        let mh = scale_px(media_pill_canvas_h(self.media_drawer, has_sub));
        self.media_dib.ensure(mw, mh);
        if self.media_dib.bits.is_null() {
            return;
        }
        let view = self.media_pill_view();
        let out = std::slice::from_raw_parts_mut(self.media_dib.bits, (mw * mh * 4) as usize);
        render_media_pill(
            out,
            &self.media,
            self.media_expand_spring.pos,
            self.media_eq_phase,
            self.media_seek_drag_ms,
            self.media_pill_hover,
            &view,
            &self.text,
        );
        self.sync_media_pill_window();
    }

    unsafe fn sync_media_pill_window(&mut self) {
        if !self.media_pill_shown || self.media_dib.bits.is_null() {
            return;
        }
        let has_sub = self.current_media_subtitle().0.is_some();
        let mw = scale_px(MEDIA_W);
        let mh = scale_px(media_pill_canvas_h(self.media_drawer, has_sub));
        let sw = (self.screen_rect.right - self.screen_rect.left).max(mw);
        let sh = (self.screen_rect.bottom - self.screen_rect.top).max(mh);
        let t = self.media_reveal_spring.pos;
        let slide = ((1.0 - t) * scale_px(26) as f32).round() as i32;
        let (mx, my) = match self.media_dock_edge {
            1 => {
                // Left edge: slides smoothly in from left, vertically positioned by media_side_y_pct
                let pad_top = scale_px(12);
                let pad_bot = scale_px(76);
                let usable_h = (sh - mh - pad_top - pad_bot).max(0);
                let y = self.screen_rect.top
                    + pad_top
                    + ((usable_h as f32 * (self.media_side_y_pct.min(1000) as f32 / 1000.0)).round()
                        as i32);
                (self.screen_rect.left - slide, y)
            }
            2 => {
                // Right edge: slides smoothly in from right, vertically positioned by media_side_y_pct
                let pad_top = scale_px(12);
                let pad_bot = scale_px(76);
                let usable_h = (sh - mh - pad_top - pad_bot).max(0);
                let y = self.screen_rect.top
                    + pad_top
                    + ((usable_h as f32 * (self.media_side_y_pct.min(1000) as f32 / 1000.0)).round()
                        as i32);
                (self.screen_rect.right - mw + slide, y)
            }
            _ => {
                // Top edge: slides down from top, horizontally draggable across screen (500 = center)
                let pad = scale_px(8);
                let usable_w = (sw - mw - pad * 2).max(0);
                let x = self.screen_rect.left
                    + pad
                    + ((usable_w as f32 * (self.media_top_x_pct.min(1000) as f32 / 1000.0)).round()
                        as i32);
                let y = self.screen_rect.top + scale_px(4) - slide;
                (x, y)
            }
        };
        let alpha = (t.clamp(0.0, 1.0) * 255.0).round() as u8;
        push_dib_alpha(self.media_hwnd, &self.media_dib, Some((mx, my)), alpha);
    }

    /// Returns `true` when the user is actively looking at the media player or the exact playing browser tab
    /// (so we hide the floating pill until they minimize it or switch to another tab/app!).
    unsafe fn is_media_source_foreground(&self) -> bool {
        if !self.media.has_session {
            return false;
        }
        let fg = GetForegroundWindow();
        if fg.is_null() {
            return false;
        }
        if fg == self.dock_hwnd
            || fg == self.media_hwnd
            || fg == self.control_hwnd
            || fg == self.calendar_hwnd
            || fg == self.ai_hwnd
            || fg == self.usage_hwnd
            || fg == self.opt_hwnd
            || fg == self.power_hwnd
            || fg == self.tray_hwnd
            || fg == self.launcher_hwnd
        {
            return false;
        }
        // Ignore floating always-on-top Picture-in-Picture windows (Chrome Document PiP / HTML5 PiP)
        // so opening or clicking inside PiP NEVER hides the Floating Media Pill!
        let fg_ex = GetWindowLongW(fg, GWL_EXSTYLE) as u32;
        if (fg_ex & WS_EX_TOPMOST) != 0 {
            return false;
        }
        let fg_exe = apps::get_exe_path(fg)
            .and_then(|p| {
                std::path::Path::new(&p)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_ascii_lowercase())
            })
            .unwrap_or_default();
        if fg_exe.is_empty() {
            return false;
        }

        let src = self.media.source_app.to_ascii_lowercase();
        let is_browser_src = src.contains("chrome")
            || src.contains("edge")
            || src.contains("brave")
            || src.contains("firefox")
            || src.contains("opera")
            || src.contains("vivaldi")
            || src.contains("arc")
            || src.contains("zen");

        if is_browser_src {
            let same_browser = (src.contains("chrome") && fg_exe == "chrome")
                || (src.contains("edge") && fg_exe == "msedge")
                || (src.contains("brave") && fg_exe == "brave")
                || (src.contains("firefox") && fg_exe == "firefox")
                || (src.contains("opera") && fg_exe == "opera")
                || (src.contains("vivaldi") && fg_exe == "vivaldi")
                || (src.contains("arc") && fg_exe == "arc")
                || (src.contains("zen") && fg_exe == "zen");
            if !same_browser {
                return false;
            }
            let fg_title = apps::get_window_title(fg).to_ascii_lowercase();
            let media_t = self.media.title.trim().to_ascii_lowercase();
            if media_t.is_empty() {
                return true;
            }
            let needle: String = media_t.chars().take(14).collect();
            fg_title.contains(&needle)
        } else if !src.is_empty() {
            src.contains(&fg_exe) || fg_exe.contains(&src)
        } else {
            false
        }
    }

    unsafe fn sync_media_pill_visibility(&mut self) {
        if !self.floating_media_pill || self.dock_hidden_for_fullscreen {
            self.hide_media_pill_now();
            return;
        }
        if !self.media.has_session {
            if self.media_pill_shown {
                KillTimer(self.dock_hwnd, TIMER_MEDIA_EQ);
                self.media_reveal_spring.set_target(0.0);
                self.start_anim();
            }
            return;
        }

        // Detect leaving/minimizing the playing video tab -> trigger Auto Picture-in-Picture if enabled!
        let src_fg = self.is_media_source_foreground();
        let pip_op_active = media_bridge::is_pip_op_active();
        if !pip_op_active {
            if self.media_was_source_fg && !src_fg && self.media.playing && self.media_auto_pip {
                if media_bridge::is_connected_fresh()
                    && self.media_bridge.is_video
                    && !self.media_bridge.pip_active
                    && self.media_auto_pip_sent_title.as_deref() != Some(self.media.title.as_str())
                {
                    self.media_auto_pip_sent_title = Some(self.media.title.clone());
                    media_bridge::trigger_pip_enter_reliable(
                        self.media.source_app.clone(),
                        self.media.title.clone(),
                        450,
                    );
                }
            }
            if src_fg {
                self.media_auto_pip_sent_title = None;
            }
            self.media_was_source_fg = src_fg;
        }

        // Hide automatically whenever you are already looking at the playing tab/app (unless Always Show,
        // a Media Pill drawer is open, or PiP is mid-open/restore!), and reset temporary `×` dismiss!
        let drawer_open = self.media_drawer != MediaDrawerMode::Closed;
        if src_fg
            && !pip_op_active
            && !self.media_always_show
            && !drawer_open
            && !self.media_pill_hovered
            && self.media_seek_drag_ms.is_none()
            && !self.media_speed_dragging
            && !self.media_pos_dragging
        {
            self.media_dismissed_title = None;
            if self.media_pill_shown && self.media_reveal_spring.target > 0.5 {
                self.media_reveal_spring.set_target(0.0);
                self.start_anim();
            }
            return;
        }

        if self.media.playing || self.media_always_show || drawer_open || pip_op_active {
            if self.media.playing {
                self.media_paused_since = None;
            }
            if self.media_dismissed_title.as_deref() != Some(self.media.title.as_str()) {
                if !self.media_pill_shown || self.media_reveal_spring.target < 0.5 {
                    self.show_media_pill();
                }
            }
        } else if self.media_pill_shown {
            KillTimer(self.dock_hwnd, TIMER_MEDIA_EQ);
            if !self.media_always_show
                && !self.media_pill_hovered
                && !drawer_open
                && self.media_seek_drag_ms.is_none()
                && !self.media_speed_dragging
                && !self.media_pos_dragging
                && self
                    .media_paused_since
                    .map(|t| t.elapsed().as_secs() >= 4)
                    .unwrap_or(true)
            {
                self.media_reveal_spring.set_target(0.0);
                self.start_anim();
            }
        }
    }

    unsafe fn on_media_snapshot_updated(&mut self, snap: MediaSnapshot) {
        let title_changed = snap.title != self.media.title;
        let size_changed = snap.has_session != self.media.has_session;
        let was_shown = self.media_pill_shown;
        self.media = snap;
        if title_changed {
            self.media_auto_pip_sent_title = None;
            if self.media.playing {
                self.media_dismissed_title = None;
            }
            self.maybe_fetch_lyrics_for_current();
        }
        if self.control_open && self.control_page == ControlPage::Main {
            if size_changed {
                let _ = self.reposition_and_redraw_control();
            } else {
                self.redraw_control(None);
            }
        }
        if !self.media.playing && self.media_pill_shown {
            self.media_paused_since.get_or_insert_with(Instant::now);
        }
        self.sync_media_pill_visibility();
        self.sync_peek_timer();
        // Avoid double redraw when sync_media_pill_visibility() just called show_media_pill()
        if was_shown && self.media_pill_shown {
            self.redraw_media_pill();
        }
    }

    unsafe fn refresh_media_async(&mut self) {
        self.media_gen = self.media_gen.wrapping_add(1).max(1);
        let gen = self.media_gen;
        let dock_raw = self.dock_hwnd as isize;
        let _ = std::thread::Builder::new()
            .name("lucent-media".into())
            .spawn(move || {
                let snap = media::read_media_snapshot();
                if let Ok(mut g) = latest_media_slot().lock() {
                    *g = snap;
                }
                PostMessageW(dock_raw as HWND, WM_MEDIA_READY, gen, 0);
            });
    }

    unsafe fn trigger_media_action(&mut self, action: MediaAction) {
        self.media_gen = self.media_gen.wrapping_add(1).max(1);
        let gen = self.media_gen;
        let dock_raw = self.dock_hwnd as isize;
        let _ = std::thread::Builder::new()
            .name("lucent-media-act".into())
            .spawn(move || {
                media::send_media_action(action);
                std::thread::sleep(std::time::Duration::from_millis(160));
                let snap = media::read_media_snapshot();
                if let Ok(mut g) = latest_media_slot().lock() {
                    *g = snap;
                }
                PostMessageW(dock_raw as HWND, WM_MEDIA_READY, gen, 0);
            });
    }

    // ------------------------------------------------------------ Quick App Search Launcher

    unsafe fn toggle_launcher(&mut self) {
        if self.launcher_open {
            self.close_launcher();
        } else if self.last_launcher_close.elapsed().as_millis() > 220 {
            self.open_launcher();
        }
    }

    unsafe fn open_launcher(&mut self) {
        self.close_tray();
        self.close_power();
        self.close_control();
        self.close_calendar();
        self.close_ai();
        self.close_usage();
        self.close_optimizer();
        self.close_winlist();
        if self.search_index.is_empty() {
            self.search_index = apps::build_search_index();
        }
        self.launcher_open = true;
        self.search_query.clear();
        self.search_selected = 0;
        self.launcher_hover = LauncherHit::None;
        self.tracking_launcher_mouse = false;
        self.last_dock_active = Instant::now();
        self.dock_slide_target = 0.0;
        self.dock_slide = 0.0;
        self.dock_slide_spring.snap(0.0);

        let lw = scale_px(LAUNCHER_W);
        let lh = scale_px(LAUNCHER_H);
        let (dx, dy) = self.dock_origin();
        let lx = (dx + scale_px(self.metrics.pill_x)).clamp(
            self.screen_rect.left + 8,
            (self.screen_rect.right - lw - 8).max(self.screen_rect.left + 8),
        );
        let ly = (dy + scale_px(self.metrics.pill_y) - lh - scale_px(2)).max(self.screen_rect.top + 8);

        SetWindowPos(
            self.launcher_hwnd,
            HWND_TOPMOST,
            lx,
            ly,
            lw,
            lh,
            SWP_NOACTIVATE,
        );
        self.redraw_launcher(Some((lx, ly)));
        self.start_popup_spring(PopupAnimKind::Launcher, (lx, ly));
        self.activate_popup_window(self.launcher_hwnd);
        self.redraw_dock();
    }

    unsafe fn close_launcher(&mut self) {
        if !self.launcher_open {
            return;
        }
        self.launcher_open = false;
        self.tracking_launcher_mouse = false;
        self.launcher_hover = LauncherHit::None;
        self.last_launcher_close = Instant::now();
        ShowWindow(self.launcher_hwnd, SW_HIDE);
        self.launcher_dib.destroy();
        self.maybe_clear_popup_cache();
        self.redraw_dock();
    }

    // ------------------------------------------------------------ Hidden Tray Icons Popup (`^`)

    unsafe fn toggle_tray(&mut self) {
        if self.tray_open {
            self.close_tray();
        } else if self.last_tray_close.elapsed().as_millis() > 220 {
            self.open_tray();
        }
    }

    unsafe fn open_tray(&mut self) {
        self.close_launcher();
        self.close_power();
        self.close_control();
        self.close_calendar();
        self.close_ai();
        self.close_usage();
        self.close_optimizer();
        self.close_winlist();
        self.tray_entries = apps::collect_tray_entries();
        self.tray_drives = sysinfo::read_drives();
        self.tray_hover = TrayHit::None;
        self.tracking_tray_mouse = false;
        self.tray_open = true;
        self.last_dock_active = Instant::now();
        self.dock_slide_target = 0.0;
        self.dock_slide = 0.0;
        self.dock_slide_spring.snap(0.0);

        let (tw_l, th_l) =
            tray_popup_size(self.tray_entries.len(), &self.tray_drives, self.tray_drives_expanded);
        let tw = scale_px(tw_l);
        let th = scale_px(th_l);
        let (dx, dy) = self.dock_origin();
        let anchor_cx =
            dx + ((self.metrics.tray_rect[0] + self.metrics.tray_rect[2] * 0.5) * self.ui_scale).round() as i32;
        let tx = (anchor_cx - tw / 2).clamp(
            self.screen_rect.left + 8,
            (self.screen_rect.right - tw - 8).max(self.screen_rect.left + 8),
        );
        let ty = (dy + scale_px(self.metrics.pill_y) - th - scale_px(6)).max(self.screen_rect.top + 8);

        SetWindowPos(self.tray_hwnd, HWND_TOPMOST, tx, ty, tw, th, SWP_NOACTIVATE);
        self.redraw_tray(Some((tx, ty)));
        self.start_popup_spring(PopupAnimKind::Tray, (tx, ty));
        self.activate_popup_window(self.tray_hwnd);
        self.redraw_dock();
    }

    unsafe fn reposition_tray_now(&mut self) {
        if !self.tray_open {
            return;
        }
        let (tw_l, th_l) =
            tray_popup_size(self.tray_entries.len(), &self.tray_drives, self.tray_drives_expanded);
        let tw = scale_px(tw_l);
        let th = scale_px(th_l);
        let (dx, dy) = self.dock_rest_origin();
        let anchor_cx = dx
            + ((self.metrics.tray_rect[0] + self.metrics.tray_rect[2] * 0.5) * self.ui_scale)
                .round() as i32;
        let tx = (anchor_cx - tw / 2).clamp(
            self.screen_rect.left + 8,
            (self.screen_rect.right - tw - 8).max(self.screen_rect.left + 8),
        );
        let ty =
            (dy + scale_px(self.metrics.pill_y) - th - scale_px(6)).max(self.screen_rect.top + 8);
        self.popup_anim_pos = (tx, ty);
        SetWindowPos(self.tray_hwnd, HWND_TOPMOST, tx, ty, tw, th, SWP_NOACTIVATE);
        self.redraw_tray(Some((tx, ty)));
    }

    unsafe fn close_tray(&mut self) {
        if !self.tray_open {
            return;
        }
        self.tray_open = false;
        self.tracking_tray_mouse = false;
        self.tray_hover = TrayHit::None;
        self.last_tray_close = Instant::now();
        ShowWindow(self.tray_hwnd, SW_HIDE);
        self.tray_dib.destroy();
        self.tray_entries.clear();
        self.tray_drives.clear();
        self.maybe_clear_popup_cache();
        self.redraw_dock();
    }

    unsafe fn redraw_tray(&mut self, pos: Option<(i32, i32)>) {
        let (tw_l, th_l) =
            tray_popup_size(self.tray_entries.len(), &self.tray_drives, self.tray_drives_expanded);
        let tw = scale_px(tw_l);
        let th = scale_px(th_l);
        self.tray_dib.ensure(tw, th);
        if self.tray_dib.bits.is_null() {
            return;
        }
        let out = std::slice::from_raw_parts_mut(self.tray_dib.bits, (tw * th * 4) as usize);
        render_tray_popup(
            out,
            tw_l,
            th_l,
            &self.tray_drives,
            self.tray_drives_expanded,
            &self.tray_entries,
            self.tray_hover,
            &mut self.icons,
            &self.text,
        );
        push_dib(self.tray_hwnd, &self.tray_dib, pos);
    }

    // ------------------------------------------------------------ Liquid-Glass Battery & Power Popup

    unsafe fn toggle_power(&mut self) {
        if self.power_open {
            self.close_power();
        } else if self.last_power_close.elapsed().as_millis() > 220 {
            self.open_power();
        }
    }

    unsafe fn open_power(&mut self) {
        self.close_launcher();
        self.close_tray();
        self.close_control();
        self.close_calendar();
        self.close_ai();
        self.close_usage();
        self.close_optimizer();
        self.close_winlist();
        let prev_wifi = (self.sys.wifi_on, self.sys.wifi_connected, self.sys.wifi_ssid.clone());
        let prev_bt = (self.sys.bt_on, self.sys.bt_connected);
        self.sys = self.telemetry.read_with_format(self.clock_fmt, true);
        self.sys.wifi_on = prev_wifi.0;
        self.sys.wifi_connected = prev_wifi.1;
        self.sys.wifi_ssid = prev_wifi.2;
        self.sys.bt_on = prev_bt.0;
        self.sys.bt_connected = prev_bt.1;
        self.power_hover = PowerHit::None;
        self.power_confirm = None;
        self.tracking_power_mouse = false;
        self.power_open = true;
        self.last_dock_active = Instant::now();
        self.dock_slide_target = 0.0;
        self.dock_slide = 0.0;
        self.dock_slide_spring.snap(0.0);

        let pw = scale_px(POWER_W);
        let ph = scale_px(POWER_H);
        let (dx, dy) = self.dock_origin();
        let anchor_cx =
            dx + ((self.metrics.bat_rect[0] + self.metrics.bat_rect[2] * 0.5) * self.ui_scale).round() as i32;
        let px = (anchor_cx - pw / 2).clamp(
            self.screen_rect.left + 8,
            (self.screen_rect.right - pw - 8).max(self.screen_rect.left + 8),
        );
        let py = (dy + scale_px(self.metrics.pill_y) - ph - scale_px(6)).max(self.screen_rect.top + 8);

        SetWindowPos(
            self.power_hwnd,
            HWND_TOPMOST,
            px,
            py,
            pw,
            ph,
            SWP_NOACTIVATE,
        );
        self.redraw_power(Some((px, py)));
        self.start_popup_spring(PopupAnimKind::Power, (px, py));
        self.activate_popup_window(self.power_hwnd);
        self.redraw_dock();
    }

    unsafe fn close_power(&mut self) {
        if !self.power_open {
            return;
        }
        self.power_open = false;
        self.power_confirm = None;
        self.power_hover = PowerHit::None;
        if self.brightness_dragging {
            self.brightness_dragging = false;
            ReleaseCapture();
        }
        self.tracking_power_mouse = false;
        self.last_power_close = Instant::now();
        ShowWindow(self.power_hwnd, SW_HIDE);
        self.power_dib.destroy();
        self.maybe_clear_popup_cache();
        self.redraw_dock();
    }

    unsafe fn redraw_power(&mut self, pos: Option<(i32, i32)>) {
        let pw = scale_px(POWER_W);
        let ph = scale_px(POWER_H);
        self.power_dib.ensure(pw, ph);
        if self.power_dib.bits.is_null() {
            return;
        }
        let out = std::slice::from_raw_parts_mut(self.power_dib.bits, (pw * ph * 4) as usize);
        render_power_popup(
            out,
            &self.sys,
            self.power_hover,
            self.power_confirm,
            self.keep_awake.is_active(),
            &self.keep_awake.short_label(),
            &self.text,
        );
        push_dib(self.power_hwnd, &self.power_dib, pos);
    }

    // ------------------------------------------------------------ Liquid-Glass Quick Control Center Popup

    unsafe fn toggle_control(&mut self) {
        if self.control_open {
            self.close_control();
        } else if self.last_control_close.elapsed().as_millis() > 220 {
            self.open_control();
        }
    }

    unsafe fn refresh_control_wireless(&mut self, trigger_scan: bool) {
        if let Some((w_on, b_on)) = sysinfo::read_radio_states() {
            self.sys.wifi_on = w_on;
            self.sys.bt_on = b_on;
        } else {
            self.sys.bt_on = sysinfo::read_bluetooth_state();
        }
        let (wc, ssid) = sysinfo::read_wifi_state();
        self.sys.wifi_connected = wc;
        self.sys.wifi_ssid = ssid;
        if wc {
            self.sys.wifi_on = true;
        }
        match self.control_page {
            ControlPage::Wifi => {
                if self.sys.wifi_on {
                    let fresh = sysinfo::list_wifi_networks(trigger_scan);
                    if self.wifi_networks.is_empty() || trigger_scan {
                        self.wifi_networks = fresh;
                    } else {
                        // Preserve Wi-Fi row order while open so fluctuating signal bars never jump rows under your cursor!
                        for existing in &mut self.wifi_networks {
                            if let Some(f) = fresh.iter().find(|n| n.ssid == existing.ssid) {
                                existing.connected = f.connected;
                                existing.signal_pct = f.signal_pct;
                                existing.has_profile = f.has_profile;
                                existing.secured = f.secured;
                                if !f.profile_name.is_empty() {
                                    existing.profile_name = f.profile_name.clone();
                                } else if !f.has_profile {
                                    existing.profile_name.clear();
                                }
                            }
                        }
                        self.wifi_networks
                            .retain(|n| fresh.iter().any(|f| f.ssid == n.ssid));
                        for f in fresh {
                            if !self.wifi_networks.iter().any(|n| n.ssid == f.ssid) {
                                self.wifi_networks.push(f);
                            }
                        }
                    }
                    let max_sc = self.wifi_networks.len().saturating_sub(CTRL_SUB_MAX_ROWS);
                    self.control_sub_scroll = self.control_sub_scroll.min(max_sc);
                } else {
                    self.wifi_networks.clear();
                    self.control_sub_scroll = 0;
                }
                self.sys.bt_connected = self.sys.bt_on && sysinfo::has_any_bluetooth_connected();
            }
            ControlPage::Bluetooth => {
                if self.sys.bt_on {
                    let fresh = sysinfo::list_bluetooth_devices();
                    if self.bt_devices.is_empty() || trigger_scan {
                        self.bt_devices = fresh;
                    } else {
                        // Preserve row order while the Bluetooth popup is open so devices NEVER jump under your cursor!
                        for existing in &mut self.bt_devices {
                            if let Some(f) = fresh.iter().find(|d| d.address == existing.address) {
                                existing.connected = f.connected;
                                existing.name = f.name.clone();
                            }
                        }
                        self.bt_devices
                            .retain(|d| fresh.iter().any(|f| f.address == d.address));
                        for f in fresh {
                            if !self.bt_devices.iter().any(|d| d.address == f.address) {
                                self.bt_devices.push(f);
                            }
                        }
                    }
                    let max_sc = self.bt_devices.len().saturating_sub(CTRL_SUB_MAX_ROWS);
                    self.control_sub_scroll = self.control_sub_scroll.min(max_sc);
                    self.sys.bt_connected = self.bt_devices.iter().any(|d| d.connected);
                } else {
                    self.bt_devices.clear();
                    self.control_sub_scroll = 0;
                    self.sys.bt_connected = false;
                }
            }
            ControlPage::Main | ControlPage::SpeedTest | ControlPage::Audio => {
                self.sys.bt_connected = self.sys.bt_on && sysinfo::has_any_bluetooth_connected();
            }
        }
    }

    fn control_sub_radio_on(&self) -> bool {
        match self.control_page {
            ControlPage::Wifi => self.sys.wifi_on,
            ControlPage::Bluetooth => self.sys.bt_on,
            ControlPage::Main | ControlPage::SpeedTest | ControlPage::Audio => true,
        }
    }

    fn control_sub_item_count(&self) -> usize {
        match self.control_page {
            ControlPage::Wifi => self.wifi_networks.len(),
            ControlPage::Bluetooth => self.bt_devices.len(),
            ControlPage::Main | ControlPage::SpeedTest | ControlPage::Audio => 0,
        }
    }

    unsafe fn open_control(&mut self) {
        self.close_launcher();
        self.close_tray();
        self.close_power();
        self.close_calendar();
        self.close_ai();
        self.close_usage();
        self.close_optimizer();
        self.close_winlist();
        self.sys = self.telemetry.read_with_format(self.clock_fmt, false);
        self.control_page = ControlPage::Main;
        self.control_hover = ControlHit::None;
        self.control_expanded = false;
        self.control_sub_scroll = 0;
        self.control_status.clear();
        self.wifi_pw_ssid = None;
        self.wifi_pw_text.clear();
        self.volume_dragging = false;
        self.tracking_control_mouse = false;
        self.control_open = true;
        self.refresh_control_wireless(false);
        self.refresh_media_async();
        self.last_dock_active = Instant::now();
        self.dock_slide_target = 0.0;
        self.dock_slide = 0.0;
        self.dock_slide_spring.snap(0.0);

        let pos = self.reposition_and_redraw_control();
        self.start_popup_spring(PopupAnimKind::Control, pos);
        self.activate_popup_window(self.control_hwnd);
        self.redraw_dock();
    }

    unsafe fn reposition_and_redraw_control(&mut self) -> (i32, i32) {
        let (cw_l, ch_l) =
            control_popup_size(self.control_page, self.control_expanded, self.media.has_session);
        let cw = scale_px(cw_l);
        let ch = scale_px(ch_l);
        let (dx, dy) = self.dock_rest_origin();
        let anchor_cx =
            dx + ((self.metrics.vol_rect[0] + self.metrics.vol_rect[2] * 0.5) * self.ui_scale).round() as i32;
        let cx = (anchor_cx - cw / 2).clamp(
            self.screen_rect.left + 8,
            (self.screen_rect.right - cw - 8).max(self.screen_rect.left + 8),
        );
        let cy = (dy + scale_px(self.metrics.pill_y) - ch - scale_px(6))
            .clamp(self.screen_rect.top + 8, (self.screen_rect.bottom - ch - 8).max(self.screen_rect.top + 8));
        if self.popup_anim_kind == PopupAnimKind::Control {
            self.popup_anim_pos = (cx, cy);
        }
        SetWindowPos(self.control_hwnd, HWND_TOPMOST, cx, cy, cw, ch, SWP_NOACTIVATE);
        self.redraw_control(Some((cx, cy)));
        (cx, cy)
    }

    unsafe fn close_control(&mut self) {
        if !self.control_open {
            return;
        }
        self.stop_speed_test();
        self.control_open = false;
        self.control_page = ControlPage::Main;
        self.control_expanded = false;
        self.control_hover = ControlHit::None;
        self.control_sub_scroll = 0;
        self.control_status.clear();
        self.wifi_pw_ssid = None;
        self.wifi_pw_text.clear();
        if self.volume_dragging {
            self.volume_dragging = false;
            ReleaseCapture();
        }
        self.tracking_control_mouse = false;
        self.audio_drag_app_idx = None;
        self.audio_mixer = AudioMixerSnapshot::default();
        if !self.opt_open {
            self.net_meter.release_buffer();
        }
        self.last_control_close = Instant::now();
        ShowWindow(self.control_hwnd, SW_HIDE);
        self.control_dib.destroy();
        self.maybe_clear_popup_cache();
        self.redraw_dock();
    }

    unsafe fn redraw_control(&mut self, pos: Option<(i32, i32)>) {
        let (cw_l, ch_l) =
            control_popup_size(self.control_page, self.control_expanded, self.media.has_session);
        let cw = scale_px(cw_l);
        let ch = scale_px(ch_l);
        self.control_dib.ensure(cw, ch);
        if self.control_dib.bits.is_null() {
            return;
        }
        let out = std::slice::from_raw_parts_mut(self.control_dib.bits, (cw * ch * 4) as usize);
        render_control_popup(
            out,
            &self.sys,
            self.control_page,
            self.control_hover,
            self.control_expanded,
            &self.wifi_networks,
            &self.bt_devices,
            self.control_sub_scroll,
            &self.control_status,
            self.wifi_pw_ssid.as_deref(),
            self.wifi_pw_text.chars().count(),
            &self.speed_snapshot,
            &self.media,
            &self.audio_mixer,
            &self.net_speed,
            &self.text,
        );
        push_dib(self.control_hwnd, &self.control_dib, pos);
    }

    fn stop_speed_test(&mut self) {
        self.speed_gen = self.speed_gen.wrapping_add(1).max(1);
        if let Some(h) = self.speed_handle.take() {
            h.stop();
        }
    }

    unsafe fn start_or_restart_speed_test(&mut self) {
        self.stop_speed_test();
        let gen = self.speed_gen;
        let handle = speedtest::start_speed_test(self.control_hwnd, WM_SPEED_UPDATE, gen);
        self.speed_snapshot = handle.snapshot();
        self.speed_handle = Some(handle);
        self.redraw_control(None);
    }

    unsafe fn open_speed_test(&mut self) {
        self.speed_return_page = if self.control_page == ControlPage::Wifi {
            ControlPage::Wifi
        } else {
            ControlPage::Main
        };
        self.control_page = ControlPage::SpeedTest;
        self.control_hover = ControlHit::None;
        self.wifi_pw_ssid = None;
        self.wifi_pw_text.clear();
        self.stop_speed_test();
        let gen = self.speed_gen;
        let handle = speedtest::start_speed_test(self.control_hwnd, WM_SPEED_UPDATE, gen);
        self.speed_snapshot = handle.snapshot();
        self.speed_handle = Some(handle);
        self.reposition_and_redraw_control();
    }

    unsafe fn spawn_radio_toggle(&mut self, kind: i32, target_on: bool) {
        if kind == 1 {
            self.sys.wifi_on = target_on;
            if !target_on {
                self.sys.wifi_connected = false;
                self.sys.wifi_ssid.clear();
                self.wifi_networks.clear();
                self.wifi_pw_ssid = None;
                self.wifi_pw_text.clear();
            }
            self.control_status = if target_on {
                "Turning Wi-Fi on...".to_string()
            } else {
                "Turning Wi-Fi off...".to_string()
            };
        } else {
            self.sys.bt_on = target_on;
            if !target_on {
                self.bt_devices.clear();
            }
            self.control_status = if target_on {
                "Turning Bluetooth on...".to_string()
            } else {
                "Turning Bluetooth off...".to_string()
            };
        }
        self.redraw_control(None);
        let hwnd_raw = self.control_hwnd as isize;
        let _ = std::thread::Builder::new().name("lucent-radio".into()).spawn(move || {
            let _ = sysinfo::set_radio_state(kind, target_on);
            std::thread::sleep(std::time::Duration::from_millis(if kind == 3 { 550 } else { 400 }));
            PostMessageW(hwnd_raw as HWND, WM_CTRL_REFRESH, 0, 0);
        });
    }

    unsafe fn start_wifi_connect(
        &mut self,
        ssid: String,
        profile_name: String,
        password: Option<String>,
        secured: bool,
    ) {
        if self.wifi_op_busy {
            return;
        }
        self.wifi_op_busy = true;
        self.wifi_op_gen = (self.wifi_op_gen.wrapping_add(1) & 0x0FFF_FFFF).max(1);
        let token = CTRL_OP_WIFI_MASK | self.wifi_op_gen;
        self.control_status = format!("Connecting to {ssid}...");
        self.redraw_control(None);
        let hwnd_raw = self.control_hwnd as isize;
        let _ = std::thread::Builder::new().name("lucent-wifi".into()).spawn(move || {
            let initiated = sysinfo::connect_wifi_network(&ssid, &profile_name, password.as_deref(), secured);
            let mut connected = false;
            if initiated {
                // Poll up to ~3.2s so WPA2/DHCP handshakes show Connected cleanly without premature clear
                for _ in 0..8 {
                    std::thread::sleep(std::time::Duration::from_millis(400));
                    let (wc, cur_ssid) = sysinfo::read_wifi_state();
                    if wc && cur_ssid.eq_ignore_ascii_case(&ssid) {
                        connected = true;
                        break;
                    }
                }
            }
            PostMessageW(hwnd_raw as HWND, WM_CTRL_REFRESH, token, if connected { 1 } else { 0 });
        });
    }

    unsafe fn start_wifi_disconnect(&mut self, ssid: String) {
        if self.wifi_op_busy {
            return;
        }
        self.wifi_op_busy = true;
        self.wifi_op_gen = (self.wifi_op_gen.wrapping_add(1) & 0x0FFF_FFFF).max(1);
        let token = CTRL_OP_WIFI_MASK | self.wifi_op_gen;
        self.control_status = format!("Disconnecting {ssid}...");
        self.redraw_control(None);
        let hwnd_raw = self.control_hwnd as isize;
        let _ = std::thread::Builder::new().name("lucent-wifi".into()).spawn(move || {
            let _ = sysinfo::disconnect_wifi();
            std::thread::sleep(std::time::Duration::from_millis(450));
            PostMessageW(hwnd_raw as HWND, WM_CTRL_REFRESH, token, 1);
        });
    }

    unsafe fn start_wifi_forget(&mut self, ssid: String, profile_name: String) {
        if self.wifi_op_busy {
            return;
        }
        let prof = if !profile_name.is_empty() { profile_name } else { ssid.clone() };
        self.wifi_op_busy = true;
        self.wifi_op_gen = (self.wifi_op_gen.wrapping_add(1) & 0x0FFF_FFFF).max(1);
        let token = CTRL_OP_WIFI_MASK | self.wifi_op_gen;
        self.control_status = format!("Forgetting {ssid}...");
        self.redraw_control(None);
        let hwnd_raw = self.control_hwnd as isize;
        let _ = std::thread::Builder::new().name("lucent-wifi".into()).spawn(move || {
            let _ = sysinfo::forget_wifi_profile(&prof);
            std::thread::sleep(std::time::Duration::from_millis(450));
            PostMessageW(hwnd_raw as HWND, WM_CTRL_REFRESH, token, 1);
        });
    }

    unsafe fn submit_wifi_password(&mut self) {
        let Some(ssid) = self.wifi_pw_ssid.take() else {
            return;
        };
        let pw = std::mem::take(&mut self.wifi_pw_text);
        if pw.is_empty() {
            self.redraw_control(None);
            return;
        }
        self.start_wifi_connect(ssid, String::new(), Some(pw), true);
    }

    // ------------------------------------------------------------ Liquid-Glass Custom Calendar & Focus Popup

    unsafe fn toggle_calendar(&mut self) {
        if self.calendar_open {
            self.close_calendar();
        } else if self.last_calendar_close.elapsed().as_millis() > 220 {
            self.open_calendar();
        }
    }

    unsafe fn open_calendar(&mut self) {
        self.close_launcher();
        self.close_tray();
        self.close_power();
        self.close_control();
        self.close_ai();
        self.close_usage();
        self.close_optimizer();
        self.close_winlist();

        let prev_wifi = (self.sys.wifi_on, self.sys.wifi_connected, self.sys.wifi_ssid.clone());
        let prev_bt = (self.sys.bt_on, self.sys.bt_connected);
        self.sys = self.telemetry.read_with_format(self.clock_fmt, false);
        self.sys.wifi_on = prev_wifi.0;
        self.sys.wifi_connected = prev_wifi.1;
        self.sys.wifi_ssid = prev_wifi.2;
        self.sys.bt_on = prev_bt.0;
        self.sys.bt_connected = prev_bt.1;

        let (y, m, d, _, _, _, _) = sysinfo::read_local_datetime();
        let today = Ymd { year: y, month: m, day: d };
        self.calendar_page = CalendarPage::Main;
        self.calendar_view_year = today.year;
        self.calendar_view_month = today.month;
        self.calendar_selected = today;
        self.calendar_rem_scroll = 0;
        self.calendar_picked_time = None;
        self.calendar_time_picker_open = false;
        self.calendar_expanded_note_id = None;
        self.calendar_editing_note_id = None;
        self.calendar_hover = CalendarHit::None;
        self.calendar_note_editing = false;
        self.calendar_note_select_all = false;
        self.calendar_note_draft.clear();
        self.calendar_copied_until = None;
        self.calendar_last_note_click = None;
        self.tracking_calendar_mouse = false;
        self.calendar_open = true;
        self.last_dock_active = Instant::now();
        self.dock_slide_target = 0.0;
        self.dock_slide = 0.0;
        self.dock_slide_spring.snap(0.0);

        let cw = scale_px(CAL_W);
        let ch = scale_px(CAL_H);
        let (dx, dy) = self.dock_origin();
        let anchor_cx = dx
            + ((self.metrics.clock_rect[0] + self.metrics.clock_rect[2] * 0.5) * self.ui_scale)
                .round() as i32;
        let cx = (anchor_cx - cw / 2).clamp(
            self.screen_rect.left + 8,
            (self.screen_rect.right - cw - 8).max(self.screen_rect.left + 8),
        );
        // Sit cleanly above the protruding Yellow/Green Top Pin Tab (which rises 10px above pill_y)
        let cy =
            (dy + scale_px(self.metrics.pill_y) - ch - scale_px(6)).max(self.screen_rect.top + 8);

        SetWindowPos(
            self.calendar_hwnd,
            HWND_TOPMOST,
            cx,
            cy,
            cw,
            ch,
            SWP_NOACTIVATE,
        );
        self.redraw_calendar(Some((cx, cy)));
        self.start_popup_spring(PopupAnimKind::Calendar, (cx, cy));
        self.activate_popup_window(self.calendar_hwnd);
        self.redraw_dock();
    }

    fn default_picked_time() -> (u8, u8) {
        let (ty, tm, td, _, hh, mm, _) = sysinfo::read_local_datetime();
        let today = Ymd { year: ty, month: tm, day: td };
        // Default to ~15m ahead rounded up to a clean 5-minute mark
        let rem = 5 - (mm as u32 % 5);
        let add_m = 10 + rem;
        let (_, nh, nm) = add_minutes_to_datetime(today, hh as u8, mm as u8, add_m);
        (nh, nm)
    }

    fn adjust_picked_time(&mut self, delta_mins: i32) {
        let (hh, mm) = self.calendar_picked_time.unwrap_or_else(Self::default_picked_time);
        let total = (hh as i32) * 60 + (mm as i32);
        let next = (total + delta_mins).rem_euclid(1440);
        self.calendar_picked_time = Some(((next / 60) as u8, (next % 60) as u8));
    }

    fn start_editing_note(&mut self, rem: &ReminderItem) {
        self.calendar_editing_note_id = Some(rem.id);
        self.calendar_note_draft = rem.text.clone();
        self.calendar_picked_time = rem.time_hm;
        self.calendar_note_editing = true;
        self.calendar_note_select_all = false;
        self.calendar_expanded_note_id = None;
        self.calendar_time_picker_open = false;
    }

    unsafe fn copy_note_text(&mut self, text: &str) {
        if !text.is_empty() && write_clipboard_text(self.calendar_hwnd, text) {
            self.calendar_copied_until =
                Some(Instant::now() + std::time::Duration::from_millis(1600));
        }
    }

    fn commit_calendar_note_draft(&mut self) {
        let draft = std::mem::take(&mut self.calendar_note_draft);
        self.calendar_note_editing = false;
        self.calendar_note_select_all = false;
        self.calendar_time_picker_open = false;
        let explicit_hm = self.calendar_picked_time.take();
        let edit_id = self.calendar_editing_note_id.take();
        if draft.trim().is_empty() {
            return;
        }
        if let Some(id) = edit_id {
            self.calendar_notes
                .update_by_id(self.calendar_selected, id, &draft, explicit_hm);
        } else {
            self.calendar_notes
                .add_with_time(self.calendar_selected, &draft, explicit_hm);
        }
    }

    unsafe fn close_calendar(&mut self) {
        if !self.calendar_open {
            return;
        }
        // Auto-save any typed reminder if the user clicks outside without pressing Enter first
        if self.calendar_note_editing {
            self.commit_calendar_note_draft();
        }
        self.calendar_open = false;
        self.calendar_page = CalendarPage::Main;
        self.calendar_hover = CalendarHit::None;
        self.calendar_note_draft.clear();
        self.calendar_note_select_all = false;
        self.calendar_picked_time = None;
        self.calendar_time_picker_open = false;
        self.calendar_expanded_note_id = None;
        self.calendar_editing_note_id = None;
        self.calendar_copied_until = None;
        self.calendar_last_note_click = None;
        self.tracking_calendar_mouse = false;
        self.last_calendar_close = Instant::now();
        ShowWindow(self.calendar_hwnd, SW_HIDE);
        // Free popup DIB immediately on close to keep idle Private WS locked near ~3.7 MB!
        self.calendar_dib.destroy();
        self.maybe_clear_popup_cache();
        self.redraw_dock();
    }

    unsafe fn redraw_calendar(&mut self, pos: Option<(i32, i32)>) {
        let cw = scale_px(CAL_W);
        let ch = scale_px(CAL_H);
        self.calendar_dib.ensure(cw, ch);
        if self.calendar_dib.bits.is_null() {
            return;
        }
        let (y, m, d, _, hh, mm, ss) = sysinfo::read_local_datetime();
        let today = Ymd { year: y, month: m, day: d };
        let hero_fmt = ClockFormat {
            use_24h: self.clock_fmt.use_24h,
            show_seconds: true,
            ..self.clock_fmt
        };
        let hero_time = sysinfo::format_clock_time(hh, mm, ss, hero_fmt);
        let max_scroll = self.calendar_notes.list(self.calendar_selected).len().saturating_sub(3);
        if self.calendar_rem_scroll > max_scroll {
            self.calendar_rem_scroll = max_scroll;
        }
        let copied_toast = self
            .calendar_copied_until
            .map(|until| Instant::now() < until)
            .unwrap_or(false);
        if !copied_toast {
            self.calendar_copied_until = None;
        }
        if let Some(eid) = self.calendar_expanded_note_id {
            if !self
                .calendar_notes
                .list(self.calendar_selected)
                .iter()
                .any(|r| r.id == eid)
            {
                self.calendar_expanded_note_id = None;
            }
        }
        let out = std::slice::from_raw_parts_mut(self.calendar_dib.bits, (cw * ch * 4) as usize);
        let calc_res = if self.calendar_page == CalendarPage::Calc {
            tools::eval_calc_input(&self.calc_expr)
        } else {
            None
        };
        let calc_copied = self
            .calc_copied_until
            .map(|t| Instant::now() < t)
            .unwrap_or(false);
        render_calendar_popup(
            out,
            self.calendar_page,
            self.calendar_view_year,
            self.calendar_view_month,
            today,
            self.calendar_selected,
            &hero_time,
            &self.sys,
            self.clock_fmt,
            &self.calendar_notes,
            self.calendar_rem_scroll,
            self.calendar_picked_time,
            self.calendar_time_picker_open,
            self.calendar_expanded_note_id,
            self.calendar_editing_note_id,
            self.calendar_note_editing,
            self.calendar_note_select_all,
            &self.calendar_note_draft,
            copied_toast,
            &self.focus_timer,
            self.focus_auto_dnd,
            self.reminder_popups,
            self.reminder_chime,
            self.reminder_pos,
            self.reminder_snooze_mins,
            &self.calc_expr,
            calc_res.as_deref(),
            calc_copied,
            self.calendar_hover,
            &self.text,
        );
        push_dib(self.calendar_hwnd, &self.calendar_dib, pos);
    }

    unsafe fn apply_clock_format_change(&mut self) {
        self.save_settings();
        let prev_wifi = (self.sys.wifi_on, self.sys.wifi_connected, self.sys.wifi_ssid.clone());
        let prev_bt = (self.sys.bt_on, self.sys.bt_connected);
        self.sys = self.telemetry.read_with_format(self.clock_fmt, false);
        self.sys.wifi_on = prev_wifi.0;
        self.sys.wifi_connected = prev_wifi.1;
        self.sys.wifi_ssid = prev_wifi.2;
        self.sys.bt_on = prev_bt.0;
        self.sys.bt_connected = prev_bt.1;
        self.recompute_metrics();
        self.last_dock_rect = (0, 0, 0, 0);
        self.redraw_dock();
        if self.calendar_open {
            self.redraw_calendar(None);
        }
        if self.corner_clock_shown {
            self.sync_corner_clock(false);
        }
    }

    // ------------------------------------------------------------ Liquid-Glass AI Limit Monitor Popup

    unsafe fn toggle_ai(&mut self) {
        if self.ai_open {
            self.close_ai();
        } else if self.last_ai_close.elapsed().as_millis() > 220 {
            self.open_ai();
        }
    }

    fn refresh_ai_auth_badges(&mut self) {
        for p in AiProvider::ALL {
            self.ai_auth[p.idx()] = aimonitor::detect_auth(p, &self.ai_cfg);
            self.ai_cli_installed[p.idx()] = aimonitor::cli_installed_fast(p);
        }
    }

    unsafe fn warm_ai_cli_badges_async(&mut self) {
        if self.ai_cli_scan_started {
            return;
        }
        self.ai_cli_scan_started = true;
        let hwnd_raw = self.ai_hwnd as isize;
        let _ = std::thread::Builder::new()
            .name("lucent-ai-cli".into())
            .spawn(move || {
                aimonitor::warm_cli_cache();
                PostMessageW(hwnd_raw as HWND, WM_AI_BADGES_READY, 0, 0);
            });
    }

    unsafe fn refresh_ai_providers(&mut self, force: bool) -> bool {
        if force {
            aimonitor::invalidate_cli_cache();
            self.warm_ai_cli_badges_async();
        }
        self.refresh_ai_auth_badges();
        let enabled = self.ai_cfg.enabled_providers();
        if enabled.is_empty() {
            return false;
        }
        let hwnd_raw = self.ai_hwnd as isize;
        let mut any_started = false;

        for p in enabled {
            let idx = p.idx();
            // Skip collapsed (shrunk) providers completely — zero CLI spawns & zero network calls!
            if self.ai_cfg.collapsed[idx] {
                self.ai_quotas[idx].loading = false;
                continue;
            }
            // Don't double-spawn an already in-flight fetch unless explicitly forced!
            if self.ai_quotas[idx].loading && !force {
                continue;
            }
            let min_age_secs = if p == AiProvider::Claude {
                if force { 30 } else { 60 }
            } else if p == AiProvider::Antigravity {
                if force { 0 } else { 120 }
            } else if force {
                0
            } else {
                60
            };
            let fresh = self.ai_quotas[idx]
                .fetched_at
                .map(|t| t.elapsed().as_secs() < min_age_secs)
                .unwrap_or(false);
            if fresh {
                continue;
            }
            self.ai_gen[idx] = self.ai_gen[idx].wrapping_add(1).max(1);
            let gen = self.ai_gen[idx];
            self.ai_quotas[idx].loading = true;
            self.ai_quotas[idx].error = None;
            any_started = true;

            let cfg_clone = self.ai_cfg.clone();
            let _ = std::thread::Builder::new()
                .name(format!("lucent-ai-{}", p.id_str()))
                .spawn(move || {
                    let q = aimonitor::fetch_provider(p, &cfg_clone);
                    if let Ok(mut g) = latest_ai_slot().lock() {
                        g.push((gen, q));
                    }
                    PostMessageW(hwnd_raw as HWND, WM_AI_READY, gen, 0);
                });
        }

        if any_started && self.ai_open {
            self.redraw_ai(None);
        }
        any_started
    }

    unsafe fn open_ai(&mut self) {
        self.close_launcher();
        self.close_tray();
        self.close_power();
        self.close_control();
        self.close_calendar();
        self.close_usage();
        self.close_optimizer();
        self.close_winlist();

        self.refresh_ai_auth_badges();
        self.warm_ai_cli_badges_async();
        self.ai_page = if self.ai_cfg.any_enabled() {
            AiPage::Monitor
        } else {
            AiPage::Setup
        };
        self.ai_hover = AiHit::None;
        self.ai_scroll = 0;
        self.grok_field = GrokField::None;
        self.tracking_ai_mouse = false;
        self.last_dock_active = Instant::now();
        self.dock_slide_target = 0.0;
        self.dock_slide = 0.0;
        self.dock_slide_spring.snap(0.0);

        // Start async quota fetches BEFORE rendering frame 0 so loading state renders immediately
        // without causing a redundant alpha=255 redraw during the spring fade-in!
        if self.ai_page == AiPage::Monitor {
            let _ = self.refresh_ai_providers(false);
        }
        self.ai_open = true;

        let cw = scale_px(AI_W);
        let ch = scale_px(AI_H);
        let (dx, dy) = self.dock_origin();
        let anchor_cx = dx
            + ((self.metrics.ai_rect[0] + self.metrics.ai_rect[2] * 0.5) * self.ui_scale)
                .round() as i32;
        let cx = (anchor_cx - cw / 2).clamp(
            self.screen_rect.left + 8,
            (self.screen_rect.right - cw - 8).max(self.screen_rect.left + 8),
        );
        let cy =
            (dy + scale_px(self.metrics.pill_y) - ch - scale_px(6)).max(self.screen_rect.top + 8);

        SetWindowPos(self.ai_hwnd, HWND_TOPMOST, cx, cy, cw, ch, SWP_NOACTIVATE);
        self.redraw_ai(Some((cx, cy)));
        self.start_popup_spring(PopupAnimKind::Ai, (cx, cy));
        self.activate_popup_window(self.ai_hwnd);
        self.redraw_dock();
    }

    unsafe fn close_ai(&mut self) {
        if !self.ai_open {
            return;
        }
        self.ai_open = false;
        self.ai_hover = AiHit::None;
        self.grok_field = GrokField::None;
        self.tracking_ai_mouse = false;
        self.last_ai_close = Instant::now();
        ShowWindow(self.ai_hwnd, SW_HIDE);
        self.ai_dib.destroy();
        self.maybe_clear_popup_cache();
        self.redraw_dock();
    }

    unsafe fn redraw_ai(&mut self, pos: Option<(i32, i32)>) {
        let cw = scale_px(AI_W);
        let ch = scale_px(AI_H);
        self.ai_dib.ensure(cw, ch);
        if self.ai_dib.bits.is_null() {
            return;
        }
        let out = std::slice::from_raw_parts_mut(self.ai_dib.bits, (cw * ch * 4) as usize);
        render_ai_popup(
            out,
            self.ai_page,
            &self.ai_cfg,
            self.ai_auth,
            self.ai_cli_installed,
            &self.ai_quotas,
            self.ai_scroll,
            self.grok_field,
            &self.grok_team_draft,
            &self.grok_key_draft,
            self.ai_hover,
            &self.text,
        );
        push_dib(self.ai_hwnd, &self.ai_dib, pos);
    }

    // ------------------------------------------------------------ Liquid-Glass Screen Time Today Popup

    unsafe fn toggle_usage(&mut self) {
        if self.usage_open {
            self.close_usage();
        } else if self.last_usage_close.elapsed().as_millis() > 220 {
            self.open_usage();
        }
    }

    unsafe fn open_usage(&mut self) {
        self.close_launcher();
        self.close_tray();
        self.close_power();
        self.close_control();
        self.close_calendar();
        self.close_ai();
        self.close_optimizer();
        self.close_winlist();

        self.usage_hover = UsageHit::None;
        self.tracking_usage_mouse = false;
        self.usage_open = true;
        self.last_dock_active = Instant::now();
        self.dock_slide_target = 0.0;
        self.dock_slide = 0.0;
        self.dock_slide_spring.snap(0.0);

        let uw = scale_px(USAGE_W);
        let uh = scale_px(USAGE_H);
        let (dx, dy) = self.dock_origin();
        let anchor_cx = dx
            + ((self.metrics.usage_rect[0] + self.metrics.usage_rect[2] * 0.5) * self.ui_scale)
                .round() as i32;
        let ux = (anchor_cx - uw / 2).clamp(
            self.screen_rect.left + 8,
            (self.screen_rect.right - uw - 8).max(self.screen_rect.left + 8),
        );
        let uy =
            (dy + scale_px(self.metrics.pill_y) - uh - scale_px(6)).max(self.screen_rect.top + 8);

        SetWindowPos(self.usage_hwnd, HWND_TOPMOST, ux, uy, uw, uh, SWP_NOACTIVATE);
        self.redraw_usage(Some((ux, uy)));
        self.start_popup_spring(PopupAnimKind::Usage, (ux, uy));
        self.activate_popup_window(self.usage_hwnd);
        self.redraw_dock();
    }

    unsafe fn close_usage(&mut self) {
        if !self.usage_open {
            return;
        }
        self.usage_open = false;
        self.usage_hover = UsageHit::None;
        self.tracking_usage_mouse = false;
        self.last_usage_close = Instant::now();
        ShowWindow(self.usage_hwnd, SW_HIDE);
        self.usage_dib.destroy();
        self.maybe_clear_popup_cache();
        self.redraw_dock();
    }

    unsafe fn redraw_usage(&mut self, pos: Option<(i32, i32)>) {
        let uw = scale_px(USAGE_W);
        let uh = scale_px(USAGE_H);
        self.usage_dib.ensure(uw, uh);
        if self.usage_dib.bits.is_null() {
            return;
        }
        let rows = self.screentime.top_apps(6);
        let total = self.screentime.total_secs();
        let out = std::slice::from_raw_parts_mut(self.usage_dib.bits, (uw * uh * 4) as usize);
        render_usage_popup(out, total, &rows, &mut self.icons, self.usage_hover, &self.text);
        push_dib(self.usage_hwnd, &self.usage_dib, pos);
    }

    // ------------------------------------------------------------ Centered System Health & Optimizer Popup

    fn current_opt_options(&self) -> OptimizeOptions {
        OptimizeOptions {
            eco_mode: self.opt_eco_mode,
            timer_throttle: self.opt_timer_throttle,
            trim_ram: self.opt_trim_ram,
            clean_temp: self.opt_clean_temp,
        }
    }

    unsafe fn refresh_optimizer_data(&mut self) {
        self.opt_mem = optimizer::read_mem_health();
        let (act, eff) = optimizer::read_power_mode();
        self.opt_power_actual = act;
        self.opt_power_effective = eff;
        self.opt_top_apps =
            self.optimizer
                .sample_top_apps(self.last_external_fg_hwnd, self.opt_sort_by, 5);
    }

    unsafe fn toggle_optimizer(&mut self) {
        if self.opt_open {
            self.close_optimizer();
        } else if self.last_opt_close.elapsed().as_millis() > 220 {
            self.open_optimizer();
        }
    }

    unsafe fn open_optimizer(&mut self) {
        self.close_launcher();
        self.close_tray();
        self.close_power();
        self.close_control();
        self.close_calendar();
        self.close_ai();
        self.close_usage();
        self.close_winlist();

        // Snapshot current external foreground window BEFORE activating our centered popup
        let own = [
            self.dock_hwnd,
            self.launcher_hwnd,
            self.tray_hwnd,
            self.power_hwnd,
            self.control_hwnd,
            self.calendar_hwnd,
            self.ai_hwnd,
            self.usage_hwnd,
            self.opt_hwnd,
            self.osd_hwnd,
            self.rem_hwnd,
            self.media_hwnd,
            self.corner_clock_hwnd,
            self.winlist_hwnd,
            self.preview_hwnd,
        ];
        let fg = GetForegroundWindow();
        if !fg.is_null() && !own.contains(&fg) && IsWindowVisible(fg) != 0 {
            self.last_external_fg_hwnd = fg;
        }

        self.opt_page = OptPage::Main;
        self.opt_hover = OptHit::None;
        self.tracking_opt_mouse = false;
        self.opt_status_msg.clear();
        self.opt_status_is_result = false;
        self.refresh_optimizer_data();
        self.opt_open = true;

        // Center cleanly on the primary monitor!
        let ow = scale_px(OPT_W);
        let oh = scale_px(OPT_H);
        let sw = self.screen_rect.right - self.screen_rect.left;
        let sh = self.screen_rect.bottom - self.screen_rect.top;
        let ox = (self.screen_rect.left + (sw - ow) / 2).max(self.screen_rect.left + 8);
        let oy = (self.screen_rect.top + (sh - oh) / 2).max(self.screen_rect.top + 8);

        SetWindowPos(self.opt_hwnd, HWND_TOPMOST, ox, oy, ow, oh, SWP_NOACTIVATE);
        self.redraw_optimizer(Some((ox, oy)));
        self.start_popup_spring(PopupAnimKind::Optimizer, (ox, oy));
        self.activate_popup_window(self.opt_hwnd);
        SetWindowPos(
            self.opt_hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }

    unsafe fn close_optimizer(&mut self) {
        if !self.opt_open {
            return;
        }
        self.opt_open = false;
        self.opt_page = OptPage::Main;
        self.opt_hover = OptHit::None;
        self.tracking_opt_mouse = false;
        self.last_opt_close = Instant::now();
        ShowWindow(self.opt_hwnd, SW_HIDE);
        self.opt_dib.destroy();
        self.opt_top_apps.clear();
        self.opt_top_apps.shrink_to_fit();
        self.optimizer.clear_popup_samples();
        if !self.control_open {
            self.net_meter.release_buffer();
        }
        self.maybe_clear_popup_cache();
    }

    unsafe fn redraw_optimizer(&mut self, pos: Option<(i32, i32)>) {
        let ow = scale_px(OPT_W);
        let oh = scale_px(OPT_H);
        self.opt_dib.ensure(ow, oh);
        if self.opt_dib.bits.is_null() {
            return;
        }
        let opts = self.current_opt_options();
        let throttled_apps = self.optimizer.throttled_app_count();
        let out = std::slice::from_raw_parts_mut(self.opt_dib.bits, (ow * oh * 4) as usize);
        render_optimizer_popup(
            out,
            self.opt_page,
            self.sys.cpu_pct,
            &self.opt_mem,
            &self.net_speed,
            self.opt_power_actual,
            self.opt_power_effective,
            self.sys.energy_saver,
            self.opt_sort_by,
            &self.opt_top_apps,
            throttled_apps,
            &opts,
            self.opt_auto_restore,
            self.opt_auto_eco_battery,
            self.opt_auto_boost_fullscreen,
            &self.opt_status_msg,
            self.opt_status_is_result,
            self.opt_hover,
            &self.text,
        );
        push_dib(self.opt_hwnd, &self.opt_dib, pos);
    }

    // ------------------------------------------------------------ Liquid-Glass Multi-Window Picker Popup

    unsafe fn open_winlist(&mut self, app_idx: usize, by_hover: bool) {
        let Some(item) = self.items.get(app_idx).cloned() else {
            return;
        };
        let entries = apps::collect_window_entries(&item);
        if entries.len() < 2 {
            return;
        }
        self.close_launcher();
        self.close_tray();
        self.close_power();
        self.close_control();
        self.close_calendar();
        self.close_ai();
        self.close_usage();
        self.close_optimizer();
        self.cancel_winlist_hover();

        self.winlist_app_key = item.key;
        self.winlist_app_label = item.label;
        self.winlist_launch_path = item.launch_path;
        self.winlist_entries = entries;
        self.winlist_hover = WinListHit::None;
        self.tracking_winlist_mouse = false;
        self.winlist_open = true;
        self.winlist_by_hover = by_hover;
        self.winlist_last_hover = Instant::now();
        self.last_dock_active = Instant::now();
        self.dock_slide_target = 0.0;
        self.dock_slide = 0.0;
        self.dock_slide_spring.snap(0.0);

        self.reposition_and_redraw_winlist(app_idx);
        let pos = (self.winlist_rect.0, self.winlist_rect.1);
        self.start_popup_spring(PopupAnimKind::WinList, pos);
        if by_hover {
            ShowWindow(self.winlist_hwnd, SW_SHOWNOACTIVATE);
        } else {
            self.activate_popup_window(self.winlist_hwnd);
        }
        self.sync_peek_timer();
        self.redraw_dock();
    }

    unsafe fn reposition_and_redraw_winlist(&mut self, app_idx: usize) {
        let (ww_l, wh_l) = winlist_popup_size(self.winlist_entries.len());
        let ww = scale_px(ww_l);
        let wh = scale_px(wh_l);
        let (dx, dy) = self.dock_origin();
        let anchor_cx = dx + (self.metrics.app_center_x(app_idx) * self.ui_scale).round() as i32;
        let wx = (anchor_cx - ww / 2).clamp(
            self.screen_rect.left + 8,
            (self.screen_rect.right - ww - 8).max(self.screen_rect.left + 8),
        );
        let wy = (dy + scale_px(self.metrics.pill_y) - wh + scale_px(2)).max(self.screen_rect.top + 8);
        self.winlist_rect = (wx, wy, ww, wh);
        SetWindowPos(self.winlist_hwnd, HWND_TOPMOST, wx, wy, ww, wh, SWP_NOACTIVATE);
        self.redraw_winlist(Some((wx, wy)));
    }

    unsafe fn close_winlist(&mut self) {
        self.close_preview();
        if !self.winlist_open {
            return;
        }
        self.winlist_open = false;
        self.winlist_by_hover = false;
        self.winlist_hover = WinListHit::None;
        self.tracking_winlist_mouse = false;
        self.last_winlist_close = Instant::now();
        ShowWindow(self.winlist_hwnd, SW_HIDE);
        self.winlist_dib.destroy();
        self.maybe_clear_popup_cache();
        self.sync_peek_timer();
        self.redraw_dock();
    }

    // ------------------------------------------------------------ Live GPU DWM Window Preview Card

    unsafe fn cancel_preview_hover(&mut self) {
        if self.preview_pending_row.take().is_some() {
            KillTimer(self.dock_hwnd, TIMER_PREVIEW_HOVER);
        }
    }

    unsafe fn cancel_single_preview_hover(&mut self) {
        if self.single_preview_pending_idx.take().is_some() {
            KillTimer(self.dock_hwnd, TIMER_SINGLE_PREVIEW);
        }
    }

    unsafe fn show_preview_hwnd(&mut self, target_hwnd: HWND, from_dock: bool, anchor_dock_idx: Option<usize>) {
        if target_hwnd.is_null() || self.preview_hwnd.is_null() {
            self.close_preview();
            return;
        }
        if self.preview_open
            && self.preview_target_hwnd == target_hwnd
            && self.preview_from_dock == from_dock
        {
            return;
        }

        // Unregister any previous DWM thumbnail cleanly before registering the new window
        if self.preview_thumb != 0 {
            let _ = DwmUnregisterThumbnail(self.preview_thumb);
            self.preview_thumb = 0;
        }

        let mut hthumb: isize = 0;
        if DwmRegisterThumbnail(self.preview_hwnd, target_hwnd, &mut hthumb) != 0 || hthumb == 0 {
            self.close_preview();
            return;
        }

        let mut src_sz = SIZE { cx: 16, cy: 9 };
        let _ = DwmQueryThumbnailSourceSize(hthumb, &mut src_sz);
        let sw = src_sz.cx.max(1) as f32;
        let sh = src_sz.cy.max(1) as f32;

        // Fit live preview cleanly inside 340x210 logical (scaled natively by ui_scale) while preserving aspect ratio
        let max_w = 340.0f32;
        let max_h = 210.0f32;
        let scale = (max_w / sw).min(max_h / sh).min(1.0);
        let thumb_w_l = (sw * scale).round().clamp(180.0, max_w) as i32;
        let thumb_h_l = (sh * scale).round().clamp(90.0, max_h) as i32;
        let pad_l = 6;
        let hdr_l = if from_dock { PREVIEW_HEADER_H } else { 0 };
        let pw_l = thumb_w_l + pad_l * 2;
        let ph_l = hdr_l + thumb_h_l + pad_l * 2;
        let pw = scale_px(pw_l);
        let ph = scale_px(ph_l);
        let pad = scale_px(pad_l);
        let hdr_h = scale_px(hdr_l);
        let thumb_w = (pw - pad * 2).max(16);
        let thumb_h = (ph - hdr_h - pad * 2).max(16);
        self.preview_logical_w = pw_l;

        let (px, py) = if let Some(idx) = anchor_dock_idx {
            // Single-window dock icon preview: centered cleanly right above the magnified dock icon!
            let (dx, dy) = self.dock_origin();
            let anchor_cx = dx + (self.metrics.app_center_x(idx) * self.ui_scale).round() as i32;
            let x = (anchor_cx - pw / 2).clamp(
                self.screen_rect.left + 8,
                (self.screen_rect.right - pw - 8).max(self.screen_rect.left + 8),
            );
            let y = (dy + scale_px(self.metrics.pill_y) - ph - scale_px(10)).max(self.screen_rect.top + 8);
            (x, y)
        } else {
            // Multi-window picker row preview: beside the Window Picker (right side, or flip left)
            let (wx, wy, ww, wh) = self.winlist_rect;
            let right_x = wx + ww - 4;
            let x = if right_x + pw <= self.screen_rect.right - 8 {
                right_x
            } else {
                (wx - pw + 4).max(self.screen_rect.left + 8)
            };
            let y = (wy + wh - ph - 8).clamp(
                self.screen_rect.top + 8,
                (self.screen_rect.bottom - ph - 8).max(self.screen_rect.top + 8),
            );
            (x, y)
        };

        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
            rcDestination: RECT {
                left: pad,
                top: hdr_h + pad,
                right: pad + thumb_w,
                bottom: hdr_h + pad + thumb_h,
            },
            rcSource: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            opacity: 255,
            fVisible: 1,
            fSourceClientAreaOnly: 0,
        };
        if DwmUpdateThumbnailProperties(hthumb, &props) != 0 {
            let _ = DwmUnregisterThumbnail(hthumb);
            self.close_preview();
            return;
        }

        let was_dock_prev = self.preview_from_dock;
        self.preview_thumb = hthumb;
        self.preview_target_hwnd = target_hwnd;
        self.preview_open = true;
        self.preview_from_dock = from_dock;
        self.preview_rect = (px, py, pw, ph);
        self.preview_last_hover = Instant::now();
        self.preview_close_hover = false;
        self.tracking_preview_mouse = false;

        if from_dock {
            self.rebuild_preview_header();
        }

        SetWindowPos(self.preview_hwnd, HWND_TOPMOST, px, py, pw, ph, SWP_NOACTIVATE);
        ShowWindow(self.preview_hwnd, SW_SHOWNOACTIVATE);
        InvalidateRect(self.preview_hwnd, null(), 0);
        self.sync_peek_timer();
        if from_dock != was_dock_prev {
            self.redraw_dock();
        }
    }

    unsafe fn rebuild_preview_header(&mut self) {
        if !self.preview_from_dock {
            return;
        }
        let cw_l = self.preview_logical_w.max(180);
        let cw_p = scale_px(cw_l);
        let ch_p = scale_px(PREVIEW_HEADER_H);
        self.preview_hdr_dib.ensure(cw_p, ch_p);
        if self.preview_hdr_dib.bits.is_null() {
            return;
        }
        let out = std::slice::from_raw_parts_mut(
            self.preview_hdr_dib.bits,
            (cw_p * ch_p * 4) as usize,
        );
        render_preview_header(
            out,
            cw_l,
            PREVIEW_HEADER_H,
            &self.preview_title,
            &self.preview_app_key,
            &self.preview_launch_path,
            self.preview_target_hwnd,
            self.preview_close_hover,
            &mut self.icons,
            &self.text,
        );
    }

    unsafe fn show_preview_for_row(&mut self, row_idx: usize) {
        if let Some(entry) = self.winlist_entries.get(row_idx).cloned() {
            self.show_preview_hwnd(entry.hwnd, false, None);
        } else {
            self.close_preview();
        }
    }

    unsafe fn show_preview_for_dock_app(&mut self, app_idx: usize) {
        let item = self.items.get(app_idx).filter(|it| it.hwnds.len() == 1).cloned();
        if let Some(it) = item {
            let h = it.hwnds[0];
            let raw_t = apps::get_window_title(h);
            self.preview_title = if raw_t.trim().is_empty() {
                it.label.clone()
            } else {
                raw_t
            };
            self.preview_app_key = it.key;
            self.preview_launch_path = it.launch_path;
            self.show_preview_hwnd(h, true, Some(app_idx));
        } else {
            self.close_preview();
        }
    }

    unsafe fn close_preview(&mut self) {
        self.cancel_preview_hover();
        self.cancel_single_preview_hover();
        if self.preview_thumb != 0 {
            let _ = DwmUnregisterThumbnail(self.preview_thumb);
            self.preview_thumb = 0;
        }
        self.preview_target_hwnd = null_mut();
        self.preview_close_hover = false;
        self.tracking_preview_mouse = false;
        let was_from_dock = self.preview_from_dock;
        self.preview_from_dock = false;
        if self.preview_open {
            self.preview_open = false;
            if !self.preview_hwnd.is_null() {
                ShowWindow(self.preview_hwnd, SW_HIDE);
            }
            self.preview_hdr_dib.destroy();
            self.sync_peek_timer();
            if was_from_dock && self.dock_shown {
                self.redraw_dock();
            }
        }
    }

    unsafe fn redraw_winlist(&mut self, pos: Option<(i32, i32)>) {
        let (ww_l, wh_l) = winlist_popup_size(self.winlist_entries.len());
        let ww = scale_px(ww_l);
        let wh = scale_px(wh_l);
        self.winlist_dib.ensure(ww, wh);
        if self.winlist_dib.bits.is_null() {
            return;
        }
        let out = std::slice::from_raw_parts_mut(self.winlist_dib.bits, (ww * wh * 4) as usize);
        let ole_wl_prog = self.ole_drag_win_idx.map(|i| {
            let p = if self.ole_drag_triggered {
                1.0
            } else {
                (self.ole_drag_since.elapsed().as_secs_f32() / 0.35).clamp(0.0, 1.0)
            };
            (i, p)
        });
        render_winlist_popup(
            out,
            ww_l,
            wh_l,
            &self.winlist_app_label,
            &self.winlist_app_key,
            &self.winlist_launch_path,
            &self.winlist_entries,
            self.winlist_hover,
            ole_wl_prog,
            &mut self.icons,
            &self.text,
        );
        push_dib(self.winlist_hwnd, &self.winlist_dib, pos);
    }

    unsafe fn redraw_launcher(&mut self, pos: Option<(i32, i32)>) {
        let lw = scale_px(LAUNCHER_W);
        let lh = scale_px(LAUNCHER_H);
        self.launcher_dib.ensure(lw, lh);
        if self.launcher_dib.bits.is_null() {
            return;
        }
        let results = apps::filter_search(&self.search_index, &self.search_query, LAUNCHER_MAX_ROWS);
        if !results.is_empty() && self.search_selected >= results.len() {
            self.search_selected = results.len() - 1;
        }
        let out = std::slice::from_raw_parts_mut(
            self.launcher_dib.bits,
            (lw * lh * 4) as usize,
        );
        render_launcher(
            out,
            &self.search_query,
            &results,
            self.search_selected,
            self.launcher_hover,
            &mut self.icons,
            &self.text,
        );
        push_dib(self.launcher_hwnd, &self.launcher_dib, pos);
    }

    unsafe fn take_selected_search_result(&mut self, idx: usize) -> Option<String> {
        let target = {
            let results =
                apps::filter_search(&self.search_index, &self.search_query, LAUNCHER_MAX_ROWS);
            results.get(idx).map(|e| e.path.clone())
        };
        self.close_launcher();
        target
    }

    unsafe fn build_dock_menu(&mut self, app_idx: Option<usize>) -> *mut c_void {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return null_mut();
        }
        let add = |id: usize, text: &str, checked: bool| {
            let w = wide(text);
            let flags = MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED };
            AppendMenuW(menu, flags, id, w.as_ptr());
        };

        self.context_app_idx = app_idx;
        if let Some(i) = app_idx {
            if let Some(item) = self.items.get(i) {
                add(CMD_APP_NEW, &format!("Open {}", item.label), false);
                add(
                    CMD_APP_PIN,
                    if item.pinned {
                        "Unpin from Dock"
                    } else {
                        "Pin to Dock"
                    },
                    false,
                );
                if !item.hwnds.is_empty() {
                    let stem = exe_stem_lower_from_path(&item.launch_path);
                    let has_audio = !stem.is_empty()
                        && (self.dock_audio_ind.playing_exe_stems.iter().any(|s| s == &stem)
                            || self.dock_audio_ind.muted_exe_stems.iter().any(|s| s == &stem));
                    if has_audio {
                        let is_muted = self.dock_audio_ind.muted_exe_stems.iter().any(|s| s == &stem);
                        let mute_lbl = if is_muted {
                            format!("Unmute {}", item.label)
                        } else {
                            format!("Mute {}", item.label)
                        };
                        add(CMD_APP_MUTE, &mute_lbl, false);
                    }
                    // Owner-drawn soft pastel-red row so "Close Window" is unmistakably clear!
                    AppendMenuW(menu, MF_OWNERDRAW_FLAG, CMD_APP_CLOSE, null());
                }
                AppendMenuW(menu, MF_SEPARATOR, 0, null());
            }
        }

        let mode = taskbar::current_mode();
        add(
            CMD_TB_HIDDEN,
            "Windows Taskbar: Hidden",
            mode == TaskbarMode::CompletelyHidden,
        );
        add(
            CMD_TB_AUTOHIDE,
            "Windows Taskbar: Auto-Hide",
            mode == TaskbarMode::AutoHide,
        );
        add(
            CMD_TB_NATIVE,
            "Windows Taskbar: Visible (Ctrl+Alt+Shift+R)",
            mode == TaskbarMode::Native,
        );
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        add(
            CMD_TOGGLE_WINKEY,
            "Use Custom Quick Search (Win Key)",
            winkey::is_winkey_enabled(),
        );
        add(
            CMD_TOGGLE_CUSTOM_CALENDAR,
            "Use Custom Calendar && Focus",
            self.custom_calendar,
        );
        add(
            CMD_TOGGLE_MEDIA_PILL,
            "Floating Media Pill (Top)",
            self.floating_media_pill,
        );
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        add(
            CMD_TOGGLE_AUTOHIDE_DOCK,
            "Pin Dock (Always Visible)",
            !self.auto_hide_dock,
        );
        add(
            CMD_TOGGLE_SHOW_PIN_TAB,
            "Show Top Pin Tab",
            self.show_pin_tab,
        );
        add(
            CMD_TOGGLE_CORNER_CLOCK,
            "Corner Clock (When Hidden)",
            self.show_corner_clock,
        );
        let size_menu = CreatePopupMenu();
        if !size_menu.is_null() {
            for (id, label, pct) in [
                (CMD_SIZE_85, "Small (85%)", 85u32),
                (CMD_SIZE_100, "Normal (100%)", 100u32),
                (CMD_SIZE_115, "Large (115%)", 115u32),
                (CMD_SIZE_130, "Extra Large (130%)", 130u32),
            ] {
                let w = wide(label);
                let flags = MF_STRING | if self.dock_size_pct == pct { MF_CHECKED } else { MF_UNCHECKED };
                AppendMenuW(size_menu, flags, id, w.as_ptr());
            }
            let sz_lbl = wide("Dock Size");
            AppendMenuW(menu, MF_POPUP, size_menu as usize, sz_lbl.as_ptr());
        }
        let theme_menu = CreatePopupMenu();
        if !theme_menu.is_null() {
            for (idx, label) in [
                "Obsidian Dark (Default)",
                "Midnight Blue",
                "Emerald Slate",
                "Frosted Graphite",
                "Windows Accent Tint",
            ]
            .iter()
            .enumerate()
            {
                let w = wide(label);
                let flags = MF_STRING
                    | if self.glass_theme == idx as u8 {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    };
                AppendMenuW(theme_menu, flags, CMD_THEME_BASE + idx, w.as_ptr());
            }
            let th_lbl = wide("Glass Theme");
            AppendMenuW(menu, MF_POPUP, theme_menu as usize, th_lbl.as_ptr());
        }
        let mon_menu = CreatePopupMenu();
        if !mon_menu.is_null() {
            let w_pri = wide("Primary Monitor");
            AppendMenuW(
                mon_menu,
                MF_STRING | if self.monitor_mode == 0 { MF_CHECKED } else { MF_UNCHECKED },
                CMD_MON_PRIMARY,
                w_pri.as_ptr(),
            );
            let w_fol = wide("Follow Active Cursor");
            AppendMenuW(
                mon_menu,
                MF_STRING | if self.monitor_mode == 1 { MF_CHECKED } else { MF_UNCHECKED },
                CMD_MON_FOLLOW,
                w_fol.as_ptr(),
            );
            let mons = enumerate_monitors();
            if mons.len() > 1 {
                AppendMenuW(mon_menu, MF_SEPARATOR, 0, null());
                for (i, m) in mons.iter().take(16).enumerate() {
                    let mw = m.rect.right - m.rect.left;
                    let mh = m.rect.bottom - m.rect.top;
                    let lbl = if m.is_primary {
                        format!("Monitor {} ({}x{}, Primary)", i + 1, mw, mh)
                    } else {
                        format!("Monitor {} ({}x{})", i + 1, mw, mh)
                    };
                    let wl = wide(&lbl);
                    let flags = MF_STRING
                        | if self.monitor_mode == (i as u8 + 2) {
                            MF_CHECKED
                        } else {
                            MF_UNCHECKED
                        };
                    AppendMenuW(mon_menu, flags, CMD_MON_INDEX_BASE + i, wl.as_ptr());
                }
            }
            let mn_lbl = wide("Display Monitor");
            AppendMenuW(menu, MF_POPUP, mon_menu as usize, mn_lbl.as_ptr());
        }
        add(
            CMD_TOGGLE_AUTOSTART,
            "Instant Auto-Start on Login",
            autostart::is_enabled(),
        );
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        let upd_lbl = format!("Check for Updates... (v{})", updater::CURRENT_VERSION);
        add(CMD_CHECK_UPDATES, &upd_lbl, false);
        add(CMD_EXIT, "Exit Lucent Rust", false);
        menu
    }

    unsafe fn handle_menu_cmd(&mut self, cmd: usize) -> MenuPostAction {
        match cmd {
            CMD_APP_NEW => {
                if let Some(i) = self.context_app_idx {
                    if let Some(item) = self.items.get(i) {
                        return MenuPostAction::Launch(item.launch_path.clone());
                    }
                }
            }
            CMD_APP_PIN => {
                if let Some(i) = self.context_app_idx {
                    if let Some(item) = self.items.get(i).cloned() {
                        if item.pinned {
                            self.pinned.retain(|(_, p)| p.to_ascii_lowercase() != item.key);
                        } else if !item.launch_path.is_empty() {
                            self.pinned.push((item.label, item.launch_path));
                        }
                        apps::save_pinned(&self.pinned);
                        self.refresh_data();
                    }
                }
            }
            CMD_APP_MUTE => {
                if let Some(i) = self.context_app_idx {
                    if let Some(item) = self.items.get(i) {
                        let stem = exe_stem_lower_from_path(&item.launch_path);
                        let lbl = item.label.clone();
                        if let Some(muted) = audio_mixer::toggle_app_mute_by_exe(&stem) {
                            self.dock_audio_ind = audio_mixer::read_dock_audio_indicators();
                            self.redraw_dock();
                            self.show_osd(
                                OsdKind::AiQuota {
                                    label: if muted {
                                        format!("Muted {lbl}")
                                    } else {
                                        format!("Unmuted {lbl}")
                                    },
                                    low: muted,
                                },
                                1500,
                            );
                        }
                    }
                }
            }
            CMD_APP_CLOSE => {
                if let Some(i) = self.context_app_idx {
                    if let Some(item) = self.items.get(i) {
                        apps::close_item_windows(item);
                    }
                }
            }
            CMD_TB_HIDDEN => return MenuPostAction::SetTaskbar(TaskbarMode::CompletelyHidden),
            CMD_TB_AUTOHIDE => return MenuPostAction::SetTaskbar(TaskbarMode::AutoHide),
            CMD_TB_NATIVE => {
                return MenuPostAction::SetTaskbar(TaskbarMode::Native);
            }
            CMD_TOGGLE_AUTOHIDE_DOCK => {
                self.auto_hide_dock = !self.auto_hide_dock;
                self.save_settings();
                self.last_dock_active = Instant::now();
                self.sync_peek_timer();
                if !self.auto_hide_dock {
                    self.dock_slide_target = 0.0;
                    self.hide_corner_clock_now();
                    self.start_anim();
                }
                self.redraw_dock();
            }
            CMD_TOGGLE_SHOW_PIN_TAB => {
                self.show_pin_tab = !self.show_pin_tab;
                if !self.show_pin_tab && self.hover == DockHit::PinDock {
                    self.hover = DockHit::None;
                }
                self.save_settings();
                self.redraw_dock();
            }
            CMD_TOGGLE_CORNER_CLOCK => {
                self.show_corner_clock = !self.show_corner_clock;
                self.save_settings();
                if !self.show_corner_clock {
                    self.hide_corner_clock_now();
                } else {
                    self.sync_corner_clock(false);
                }
            }
            CMD_SIZE_85 | CMD_SIZE_100 | CMD_SIZE_115 | CMD_SIZE_130 => {
                let pct = match cmd {
                    CMD_SIZE_85 => 85,
                    CMD_SIZE_115 => 115,
                    CMD_SIZE_130 => 130,
                    _ => 100,
                };
                if self.dock_size_pct != pct {
                    self.dock_size_pct = pct;
                    self.save_settings();
                    self.handle_display_change();
                }
            }
            CMD_TOGGLE_WINKEY => {
                winkey::set_winkey_enabled(!winkey::is_winkey_enabled());
            }
            CMD_TOGGLE_CUSTOM_CALENDAR => {
                self.custom_calendar = !self.custom_calendar;
                if !self.custom_calendar {
                    self.close_calendar();
                }
                self.save_settings();
            }
            CMD_TOGGLE_MEDIA_PILL => {
                self.floating_media_pill = !self.floating_media_pill;
                media::set_media_watcher_enabled(self.floating_media_pill);
                if !self.floating_media_pill {
                    self.hide_media_pill_now();
                } else if self.media.has_session && self.media.playing {
                    self.media_dismissed_title = None;
                    self.show_media_pill();
                }
                self.save_settings();
            }
            CMD_TOGGLE_AUTOSTART => return MenuPostAction::ToggleAutostart,
            CMD_CHECK_UPDATES => {
                updater::check_for_updates_async(self.dock_hwnd);
            }
            c if (CMD_THEME_BASE..CMD_THEME_BASE + 5).contains(&c) => {
                let theme = (c - CMD_THEME_BASE) as u8;
                self.glass_theme = theme;
                let accent = sysinfo::read_windows_accent_rgb();
                set_glass_theme(theme, accent);
                self.save_settings();
                self.redraw_dock();
                if self.corner_clock_shown {
                    self.sync_corner_clock(true);
                }
            }
            CMD_MON_PRIMARY | CMD_MON_FOLLOW => {
                let next = if cmd == CMD_MON_PRIMARY { 0 } else { 1 };
                if self.monitor_mode != next {
                    self.monitor_mode = next;
                    self.save_settings();
                    self.handle_display_change();
                }
            }
            c if (CMD_MON_INDEX_BASE..CMD_MON_INDEX_BASE + 16).contains(&c) => {
                let next = (c - CMD_MON_INDEX_BASE + 2) as u8;
                if self.monitor_mode != next {
                    self.monitor_mode = next;
                    self.save_settings();
                    self.handle_display_change();
                }
            }
            CMD_EXIT => return MenuPostAction::Exit(self.dock_hwnd),
            _ => {}
        }
        MenuPostAction::None
    }

    unsafe fn cleanup(&mut self) {
        KillTimer(self.dock_hwnd, TIMER_ANIM);
        KillTimer(self.dock_hwnd, TIMER_POLL);
        KillTimer(self.dock_hwnd, TIMER_PEEK);
        KillTimer(self.dock_hwnd, TIMER_VOL_CLICK);
        KillTimer(self.dock_hwnd, TIMER_WINLIST_HOVER);
        KillTimer(self.dock_hwnd, TIMER_PREVIEW_HOVER);
        KillTimer(self.dock_hwnd, TIMER_SINGLE_PREVIEW);
        KillTimer(self.dock_hwnd, TIMER_BAT_CLICK);
        KillTimer(self.dock_hwnd, TIMER_TERM_CLICK);
        KillTimer(self.dock_hwnd, TIMER_STATS_CLICK);
        KillTimer(self.dock_hwnd, TIMER_START_CLICK);
        KillTimer(self.dock_hwnd, TIMER_MEDIA_EQ);
        KillTimer(self.dock_hwnd, TIMER_OSD_HIDE);
        KillTimer(self.dock_hwnd, TIMER_MEDIA_DISMISS);
        let _ = self.optimizer.restore_all();
        self.keep_awake.set_mode(KeepAwakeMode::Off);
        media::stop_media_watcher();
        media_bridge::stop_bridge_server();
        self.screentime.save();
        self.stop_speed_test();
        self.close_preview();
        self.animating = false;
        self.vol_click_pending = false;
        self.bat_click_pending = false;
        self.term_click_pending = false;
        self.stats_click_pending = false;
        self.start_click_pending = false;
        self.winlist_pending_idx = None;
        winkey::stop();
        taskbar::restore_for_exit();
        ole_drop::revoke_drop_target(self.dock_hwnd);
        ole_drop::revoke_drop_target(self.winlist_hwnd);
        for h in [
            self.launcher_hwnd,
            self.tray_hwnd,
            self.power_hwnd,
            self.control_hwnd,
            self.calendar_hwnd,
            self.ai_hwnd,
            self.usage_hwnd,
            self.opt_hwnd,
            self.osd_hwnd,
            self.rem_hwnd,
            self.media_hwnd,
            self.corner_clock_hwnd,
            self.winlist_hwnd,
            self.preview_hwnd,
        ] {
            if !h.is_null() {
                DestroyWindow(h);
            }
        }
        self.launcher_hwnd = null_mut();
        self.tray_hwnd = null_mut();
        self.power_hwnd = null_mut();
        self.control_hwnd = null_mut();
        self.calendar_hwnd = null_mut();
        self.ai_hwnd = null_mut();
        self.usage_hwnd = null_mut();
        self.opt_hwnd = null_mut();
        self.osd_hwnd = null_mut();
        self.rem_hwnd = null_mut();
        self.media_hwnd = null_mut();
        self.corner_clock_hwnd = null_mut();
        self.winlist_hwnd = null_mut();
        self.preview_hwnd = null_mut();
        if !self.preview_brush.is_null() {
            DeleteObject(self.preview_brush as _);
            self.preview_brush = null_mut();
        }
        if let Some(prev_dnd) = self.focus_timer.prev_dnd_before_focus.take() {
            let _ = sysinfo::set_dnd_state(prev_dnd);
        }
        self.dock_dib.destroy();
        self.launcher_dib.destroy();
        self.tray_dib.destroy();
        self.power_dib.destroy();
        self.control_dib.destroy();
        self.calendar_dib.destroy();
        self.ai_dib.destroy();
        self.usage_dib.destroy();
        self.opt_dib.destroy();
        self.osd_dib.destroy();
        self.rem_dib.destroy();
        self.media_dib.destroy();
        self.corner_clock_dib.destroy();
        render::clear_media_glass_cache();
        self.winlist_dib.destroy();
        self.preview_hdr_dib.destroy();
    }
}

unsafe extern "system" fn preview_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,

        WM_ERASEBKGND => return 1,

        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.is_null() {
                let mut rc: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut rc);
                with_app(|app| {
                    if !app.preview_brush.is_null() {
                        FillRect(hdc, &rc, app.preview_brush);
                    }
                    if app.preview_from_dock {
                        let cw = (rc.right - rc.left).max(1);
                        if app.preview_hdr_dib.w != cw || app.preview_hdr_dib.dc.is_null() {
                            app.rebuild_preview_header();
                        }
                        if !app.preview_hdr_dib.dc.is_null() {
                            BitBlt(
                                hdc,
                                0,
                                0,
                                app.preview_hdr_dib.w,
                                app.preview_hdr_dib.h,
                                app.preview_hdr_dib.dc,
                                0,
                                0,
                                SRCCOPY,
                            );
                        }
                    }
                });
                EndPaint(hwnd, &ps);
            }
            return 0;
        }

        WM_MOUSEMOVE => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            with_app(|app| {
                if !app.preview_from_dock {
                    return;
                }
                if !app.tracking_preview_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    app.tracking_preview_mouse = true;
                }
                app.preview_last_hover = Instant::now();
                app.last_dock_active = Instant::now();
                let cw_l = app.preview_logical_w.max(180);
                let over_x = preview_close_hit(x, y, cw_l);
                if over_x != app.preview_close_hover {
                    app.preview_close_hover = over_x;
                    app.rebuild_preview_header();
                    let hdr_rc = RECT {
                        left: 0,
                        top: 0,
                        right: scale_px(cw_l),
                        bottom: scale_px(PREVIEW_HEADER_H),
                    };
                    InvalidateRect(hwnd, &hdr_rc, 0);
                }
            });
            return 0;
        }

        WM_MOUSELEAVE => {
            with_app(|app| {
                app.tracking_preview_mouse = false;
                if app.preview_close_hover {
                    app.preview_close_hover = false;
                    app.rebuild_preview_header();
                    InvalidateRect(hwnd, null(), 0);
                }
            });
            return 0;
        }

        WM_SETCURSOR => {
            let interactive = with_app_ref(|app| app.preview_from_dock).unwrap_or(false);
            let cur = LoadCursorW(null_mut(), if interactive { IDC_HAND } else { IDC_ARROW });
            SetCursor(cur);
            return 1;
        }

        WM_LBUTTONUP => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            enum PreviewClick {
                None,
                Close(HWND),
                Focus(HWND, String),
            }
            let act = with_app(|app| {
                if !app.preview_from_dock || app.preview_target_hwnd.is_null() {
                    return PreviewClick::None;
                }
                let cw_l = app.preview_logical_w.max(180);
                let target = app.preview_target_hwnd;
                let lp = app.preview_launch_path.clone();
                if preview_close_hit(x, y, cw_l) {
                    app.close_preview();
                    PreviewClick::Close(target)
                } else {
                    app.close_preview();
                    PreviewClick::Focus(target, lp)
                }
            })
            .unwrap_or(PreviewClick::None);

            match act {
                PreviewClick::Close(h) => apps::close_specific_window(h),
                PreviewClick::Focus(h, lp) => apps::activate_specific_window(h, &lp),
                PreviewClick::None => {}
            }
            return 0;
        }

        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn winlist_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => {
            // Keep hover-opened picker non-activating until clicked so it never steals typing focus
            let by_hover = with_app_ref(|app| app.winlist_by_hover).unwrap_or(false);
            if by_hover {
                return MA_NOACTIVATE as LRESULT;
            }
        }

        WM_ACTIVATE => {
            let state = (wparam as u32) & 0xFFFF;
            if state == WA_INACTIVE {
                with_app(|app| {
                    if !app.winlist_by_hover {
                        app.close_winlist();
                    }
                });
            }
            return 0;
        }

        WM_KEYDOWN => {
            if wparam as u16 == VK_ESCAPE {
                with_app(|app| app.close_winlist());
            }
            return 0;
        }

        WM_MOUSEMOVE => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            with_app(|app| {
                if !app.tracking_winlist_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    app.tracking_winlist_mouse = true;
                }
                app.winlist_last_hover = Instant::now();
                app.last_dock_active = Instant::now();
                let h = winlist_popup_hit_test(x, y, app.winlist_entries.len());
                if h != app.winlist_hover {
                    app.winlist_hover = h;
                    app.redraw_winlist(None);
                    // Trigger live GPU window preview after 750ms hover (or switch instantly once already open!)
                    match h {
                        WinListHit::Row(idx) | WinListHit::CloseRow(idx) => {
                            if app.preview_open {
                                app.cancel_preview_hover();
                                app.show_preview_for_row(idx);
                            } else {
                                app.preview_pending_row = Some(idx);
                                SetTimer(app.dock_hwnd, TIMER_PREVIEW_HOVER, 750, None);
                            }
                        }
                        _ => {
                            app.close_preview();
                        }
                    }
                }
            });
            return 0;
        }

        WM_MOUSELEAVE => {
            with_app(|app| {
                app.tracking_winlist_mouse = false;
                app.close_preview();
                if app.winlist_hover != WinListHit::None {
                    app.winlist_hover = WinListHit::None;
                    if app.winlist_open {
                        app.redraw_winlist(None);
                    }
                }
            });
            return 0;
        }

        WM_SETCURSOR => {
            let interactive =
                with_app_ref(|app| app.winlist_hover != WinListHit::None).unwrap_or(false);
            let cur = LoadCursorW(null_mut(), if interactive { IDC_HAND } else { IDC_ARROW });
            SetCursor(cur);
            return 1;
        }

        WM_LBUTTONUP => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            enum WinListAction {
                None,
                Focus(HWND, String),
                CloseOne(HWND),
                NewWin(String),
                CloseAll(Vec<HWND>),
            }
            let act = with_app(|app| {
                match winlist_popup_hit_test(x, y, app.winlist_entries.len()) {
                    WinListHit::Row(idx) => {
                        if let Some(w) = app.winlist_entries.get(idx).cloned() {
                            let lp = app.winlist_launch_path.clone();
                            app.close_winlist();
                            WinListAction::Focus(w.hwnd, lp)
                        } else {
                            WinListAction::None
                        }
                    }
                    WinListHit::CloseRow(idx) => {
                        app.close_preview();
                        if let Some(w) = app.winlist_entries.get(idx).cloned() {
                            app.winlist_entries.remove(idx);
                            if app.winlist_entries.is_empty() {
                                app.close_winlist();
                            } else if let Some(app_i) =
                                app.items.iter().position(|it| it.key == app.winlist_app_key)
                            {
                                app.winlist_hover = WinListHit::None;
                                app.reposition_and_redraw_winlist(app_i);
                            } else {
                                app.redraw_winlist(None);
                            }
                            WinListAction::CloseOne(w.hwnd)
                        } else {
                            WinListAction::None
                        }
                    }
                    WinListHit::NewWindow => {
                        let lp = app.winlist_launch_path.clone();
                        app.close_winlist();
                        WinListAction::NewWin(lp)
                    }
                    WinListHit::CloseAll => {
                        let hs: Vec<HWND> = app.winlist_entries.iter().map(|w| w.hwnd).collect();
                        app.close_winlist();
                        WinListAction::CloseAll(hs)
                    }
                    WinListHit::None => WinListAction::None,
                }
            })
            .unwrap_or(WinListAction::None);

            match act {
                WinListAction::Focus(h, lp) => apps::activate_specific_window(h, &lp),
                WinListAction::CloseOne(h) => apps::close_specific_window(h),
                WinListAction::NewWin(lp) => apps::launch_path(&lp),
                WinListAction::CloseAll(hs) => {
                    for h in hs {
                        apps::close_specific_window(h);
                    }
                }
                WinListAction::None => {}
            }
            return 0;
        }

        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

enum MenuPostAction {
    None,
    Launch(String),
    SetTaskbar(TaskbarMode),
    ToggleAutostart,
    Exit(HWND),
}

/// Plays a gentle native Windows chime (`MessageBeep(MB_OK)`) when a Focus Session finishes.
unsafe fn play_system_chime() {
    type MessageBeepFn = unsafe extern "system" fn(u32) -> i32;
    static FN: OnceLock<Option<MessageBeepFn>> = OnceLock::new();
    let f = *FN.get_or_init(|| {
        let dll = wide("user32.dll");
        let h = LoadLibraryW(dll.as_ptr());
        if h.is_null() {
            return None;
        }
        let p = GetProcAddress(h, b"MessageBeep\0".as_ptr())?;
        Some(std::mem::transmute::<_, MessageBeepFn>(p))
    });
    if let Some(beep) = f {
        beep(0);
    }
}

unsafe extern "system" fn calendar_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            let state = (wparam as u32) & 0xFFFF;
            if state == WA_INACTIVE {
                with_app(|app| {
                    if !app.should_ignore_spurious_deactivate(hwnd, lparam as HWND) {
                        app.close_calendar();
                    }
                });
            }
            return 0;
        }

        WM_KEYDOWN => {
            let vk = wparam as u16;
            with_app(|app| {
                if app.calendar_note_editing {
                    let ctrl = (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0;
                    match vk {
                        VK_ESCAPE => {
                            app.calendar_note_editing = false;
                            app.calendar_note_select_all = false;
                            app.calendar_editing_note_id = None;
                            app.calendar_picked_time = None;
                            app.calendar_time_picker_open = false;
                            app.calendar_note_draft.clear();
                            app.redraw_calendar(None);
                        }
                        VK_RETURN => {
                            app.commit_calendar_note_draft();
                            app.redraw_calendar(None);
                        }
                        VK_BACK | 0x2E => {
                            if app.calendar_note_select_all {
                                app.calendar_note_draft.clear();
                                app.calendar_note_select_all = false;
                                app.redraw_calendar(None);
                            } else if vk == VK_BACK && app.calendar_note_draft.pop().is_some() {
                                app.redraw_calendar(None);
                            }
                        }
                        0x41 if ctrl => {
                            // Ctrl+A: select all text in the note input box
                            app.calendar_note_select_all = !app.calendar_note_draft.is_empty();
                            app.redraw_calendar(None);
                        }
                        0x43 if ctrl => {
                            // Ctrl+C: copy note draft to clipboard
                            let txt = app.calendar_note_draft.clone();
                            app.copy_note_text(&txt);
                            app.redraw_calendar(None);
                        }
                        0x58 if ctrl => {
                            // Ctrl+X: cut note draft to clipboard
                            let txt = std::mem::take(&mut app.calendar_note_draft);
                            app.calendar_note_select_all = false;
                            app.copy_note_text(&txt);
                            app.redraw_calendar(None);
                        }
                        0x56 if ctrl => {
                            // Ctrl+V: paste single-line note text from clipboard (replaces if selected all)
                            if let Some(clip) = read_clipboard_text(hwnd) {
                                if app.calendar_note_select_all {
                                    app.calendar_note_draft.clear();
                                    app.calendar_note_select_all = false;
                                }
                                for c in clip.chars() {
                                    if app.calendar_note_draft.chars().count() >= 160 {
                                        break;
                                    }
                                    if c >= ' ' && c != '\x7F' && c != '|' {
                                        app.calendar_note_draft.push(c);
                                    }
                                }
                                app.redraw_calendar(None);
                            }
                        }
                        _ => {}
                    }
                } else if app.calendar_page == CalendarPage::Calc {
                    let ctrl = (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0;
                    match vk {
                        VK_ESCAPE => {
                            app.calendar_page = CalendarPage::Main;
                            app.calendar_hover = CalendarHit::None;
                            app.redraw_calendar(None);
                        }
                        VK_BACK => {
                            if app.calc_expr.pop().is_some() {
                                app.calc_copied_until = None;
                                app.redraw_calendar(None);
                            }
                        }
                        0x2E => {
                            app.calc_expr.clear();
                            app.calc_copied_until = None;
                            app.redraw_calendar(None);
                        }
                        VK_RETURN => {
                            if let Some(res) = tools::eval_calc_input(&app.calc_expr) {
                                app.calc_expr = res;
                                app.calc_copied_until = None;
                                app.redraw_calendar(None);
                            }
                        }
                        0x43 if ctrl => {
                            if let Some(res) = tools::eval_calc_input(&app.calc_expr) {
                                write_clipboard_text(hwnd, &res);
                                app.calc_copied_until = Some(Instant::now() + std::time::Duration::from_millis(1400));
                                app.redraw_calendar(None);
                            }
                        }
                        0x56 if ctrl => {
                            if let Some(clip) = read_clipboard_text(hwnd) {
                                for c in clip.chars() {
                                    if app.calc_expr.len() >= 64 {
                                        break;
                                    }
                                    if c >= ' ' && c != '\x7F' {
                                        app.calc_expr.push(c);
                                    }
                                }
                                app.calc_copied_until = None;
                                app.redraw_calendar(None);
                            }
                        }
                        _ => {}
                    }
                } else if vk == VK_ESCAPE {
                    if app.calendar_time_picker_open {
                        app.calendar_time_picker_open = false;
                        app.redraw_calendar(None);
                    } else if app.calendar_expanded_note_id.is_some() {
                        app.calendar_expanded_note_id = None;
                        app.redraw_calendar(None);
                    } else if app.calendar_page == CalendarPage::Format {
                        app.calendar_page = CalendarPage::Main;
                        app.calendar_hover = CalendarHit::None;
                        app.redraw_calendar(None);
                    } else {
                        app.close_calendar();
                    }
                }
            });
            return 0;
        }

        WM_CHAR => {
            let ch = wparam as u32;
            if ch >= 0x20 && ch != 0x7F {
                if let Some(c) = char::from_u32(ch) {
                    if c != '|' {
                        with_app(|app| {
                            if app.calendar_note_editing {
                                if app.calendar_note_select_all {
                                    app.calendar_note_draft.clear();
                                    app.calendar_note_select_all = false;
                                }
                                if app.calendar_note_draft.chars().count() < 160 {
                                    app.calendar_note_draft.push(c);
                                    app.redraw_calendar(None);
                                }
                            } else if app.calendar_page == CalendarPage::Calc {
                                if c == '=' {
                                    if let Some(res) = tools::eval_calc_input(&app.calc_expr) {
                                        app.calc_expr = res;
                                        app.calc_copied_until = None;
                                        app.redraw_calendar(None);
                                    }
                                } else if app.calc_expr.len() < 64
                                    && (c.is_ascii_alphanumeric()
                                        || "+-*/().%^ ".contains(c))
                                {
                                    app.calc_expr.push(c);
                                    app.calc_copied_until = None;
                                    app.redraw_calendar(None);
                                }
                            }
                        });
                    }
                }
            }
            return 0;
        }

        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as u16 as i16) as i32;
            let sx = (lparam as i32 & 0xFFFF) as i16 as i32;
            let sy = ((lparam as i32 >> 16) & 0xFFFF) as i16 as i32;
            let mut wr = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            let (local_x, local_y) = if GetWindowRect(hwnd, &mut wr) != 0 {
                (to_logical_i32(sx - wr.left), to_logical_i32(sy - wr.top))
            } else {
                (0, 0)
            };
            with_app(|app| {
                if app.calendar_page != CalendarPage::Main {
                    return;
                }
                if (424..=450).contains(&local_y) && (228..=292).contains(&local_x) {
                    // Quick ±5 min scroll right on the Clock icon button!
                    app.adjust_picked_time(if delta > 0 { 5 } else { -5 });
                    app.redraw_calendar(None);
                } else if app.calendar_time_picker_open && (350..=422).contains(&local_y) {
                    // Scroll Hour (±1h on left) or Minute (±1m on right) inside the inline time picker!
                    let step = if local_x < 135 { 60 } else { 1 };
                    app.adjust_picked_time(if delta > 0 { step } else { -step });
                    app.redraw_calendar(None);
                } else if (324..=456).contains(&local_y) {
                    // Scroll unlimited reminders list
                    let max_scroll = app
                        .calendar_notes
                        .list(app.calendar_selected)
                        .len()
                        .saturating_sub(3);
                    let next = if delta > 0 {
                        app.calendar_rem_scroll.saturating_sub(1)
                    } else {
                        (app.calendar_rem_scroll + 1).min(max_scroll)
                    };
                    if next != app.calendar_rem_scroll {
                        app.calendar_rem_scroll = next;
                        app.redraw_calendar(None);
                    }
                } else if (464..=526).contains(&local_y) {
                    // Fine ±1 min Focus duration adjustment via mouse wheel!
                    app.focus_timer.adjust_mins(if delta > 0 { 1 } else { -1 });
                    app.redraw_calendar(None);
                    app.redraw_dock();
                } else if !app.calendar_note_editing {
                    let (ny, nm) = if delta > 0 {
                        prev_month(app.calendar_view_year, app.calendar_view_month)
                    } else {
                        next_month(app.calendar_view_year, app.calendar_view_month)
                    };
                    app.calendar_view_year = ny;
                    app.calendar_view_month = nm;
                    app.redraw_calendar(None);
                }
            });
            return 0;
        }

        WM_MOUSEMOVE => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            with_app(|app| {
                if !app.tracking_calendar_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    app.tracking_calendar_mouse = true;
                }
                let rem_count = app.calendar_notes.list(app.calendar_selected).len();
                let h = calendar_popup_hit_test(
                    x,
                    y,
                    app.calendar_page,
                    rem_count,
                    app.calendar_rem_scroll,
                    app.calendar_time_picker_open,
                    app.calendar_expanded_note_id.is_some(),
                );
                if h != app.calendar_hover {
                    app.calendar_hover = h;
                    app.redraw_calendar(None);
                }
            });
            return 0;
        }

        WM_MOUSELEAVE => {
            with_app(|app| {
                app.tracking_calendar_mouse = false;
                if app.calendar_hover != CalendarHit::None {
                    app.calendar_hover = CalendarHit::None;
                    if app.calendar_open {
                        app.redraw_calendar(None);
                    }
                }
            });
            return 0;
        }

        WM_SETCURSOR => {
            let interactive =
                with_app_ref(|app| app.calendar_hover != CalendarHit::None).unwrap_or(false);
            let cur = LoadCursorW(null_mut(), if interactive { IDC_HAND } else { IDC_ARROW });
            SetCursor(cur);
            return 1;
        }

        WM_RBUTTONUP => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            let open_notif = with_app(|app| {
                let rem_count = app.calendar_notes.list(app.calendar_selected).len();
                let h = calendar_popup_hit_test(
                    x,
                    y,
                    app.calendar_page,
                    rem_count,
                    app.calendar_rem_scroll,
                    app.calendar_time_picker_open,
                    app.calendar_expanded_note_id.is_some(),
                );
                match h {
                    CalendarHit::DndToggle | CalendarHit::NotificationsBtn => {
                        app.close_calendar();
                        true
                    }
                    CalendarHit::ReminderView(idx) => {
                        if let Some(txt) = app
                            .calendar_notes
                            .list(app.calendar_selected)
                            .get(idx)
                            .map(|r| r.text.clone())
                        {
                            app.copy_note_text(&txt);
                            app.redraw_calendar(None);
                        }
                        false
                    }
                    CalendarHit::NoteViewBody => {
                        if let Some(eid) = app.calendar_expanded_note_id {
                            if let Some(txt) = app
                                .calendar_notes
                                .list(app.calendar_selected)
                                .iter()
                                .find(|r| r.id == eid)
                                .map(|r| r.text.clone())
                            {
                                app.copy_note_text(&txt);
                                app.redraw_calendar(None);
                            }
                        }
                        false
                    }
                    _ => false,
                }
            })
            .unwrap_or(false);
            if open_notif {
                apps::launch_path("ms-settings:notifications");
            }
            return 0;
        }

        WM_LBUTTONUP => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            enum CalPostAction {
                None,
                NativeNotifications,
                OpenUri(&'static str),
                StartColorPicker(HWND),
            }
            let act = with_app(|app| {
                let rem_count = app.calendar_notes.list(app.calendar_selected).len();
                let hit = calendar_popup_hit_test(
                    x,
                    y,
                    app.calendar_page,
                    rem_count,
                    app.calendar_rem_scroll,
                    app.calendar_time_picker_open,
                    app.calendar_expanded_note_id.is_some(),
                );
                // Resolve clicked reminder's stable item BEFORE committing any draft (which re-sorts the list!)
                let clicked_rem = match hit {
                    CalendarHit::ReminderToggle(idx)
                    | CalendarHit::ReminderView(idx)
                    | CalendarHit::ReminderEdit(idx)
                    | CalendarHit::ReminderDelete(idx) => app
                        .calendar_notes
                        .list(app.calendar_selected)
                        .get(idx)
                        .cloned(),
                    _ => None,
                };
                let clicked_rem_id = clicked_rem.as_ref().map(|r| r.id);

                let is_note_or_time_hit = matches!(
                    hit,
                    CalendarHit::NoteBox
                        | CalendarHit::ReminderTimeChip
                        | CalendarHit::NoteSend
                        | CalendarHit::TimeClear
                        | CalendarHit::TimeQuick(_)
                        | CalendarHit::TimeHourMinus
                        | CalendarHit::TimeHourPlus
                        | CalendarHit::TimeMinMinus
                        | CalendarHit::TimeMinPlus
                        | CalendarHit::TimeDone
                );

                // Clicking anywhere outside the reminder box & inline time picker commits an in-progress draft cleanly
                if !is_note_or_time_hit {
                    app.calendar_time_picker_open = false;
                    if app.calendar_note_editing && !matches!(hit, CalendarHit::ReminderEdit(_)) {
                        app.commit_calendar_note_draft();
                    }
                }

                match hit {
                    CalendarHit::DndToggle => {
                        app.sys.dnd_on = sysinfo::set_dnd_state(!app.sys.dnd_on);
                        app.redraw_calendar(None);
                        app.redraw_dock();
                        app.show_osd(OsdKind::Dnd { on: app.sys.dnd_on }, 1400);
                        CalPostAction::None
                    }
                    CalendarHit::NotificationsBtn => {
                        app.close_calendar();
                        CalPostAction::NativeNotifications
                    }
                    CalendarHit::FormatBtn => {
                        app.calendar_page = CalendarPage::Format;
                        app.calendar_hover = CalendarHit::None;
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::FormatBack => {
                        app.calendar_page = CalendarPage::Main;
                        app.calendar_hover = CalendarHit::None;
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::TodayBtn => {
                        let (ty, tm, td, _, _, _, _) = sysinfo::read_local_datetime();
                        app.calendar_view_year = ty;
                        app.calendar_view_month = tm;
                        app.calendar_selected = Ymd {
                            year: ty,
                            month: tm,
                            day: td,
                        };
                        app.calendar_rem_scroll = 0;
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::PrevMonth => {
                        let (ny, nm) =
                            prev_month(app.calendar_view_year, app.calendar_view_month);
                        app.calendar_view_year = ny;
                        app.calendar_view_month = nm;
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::NextMonth => {
                        let (ny, nm) =
                            next_month(app.calendar_view_year, app.calendar_view_month);
                        app.calendar_view_year = ny;
                        app.calendar_view_month = nm;
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::DayCell(idx) => {
                        let cells =
                            build_month_grid(app.calendar_view_year, app.calendar_view_month);
                        if let Some(cell) = cells.get(idx) {
                            app.calendar_selected = cell.ymd;
                            app.calendar_rem_scroll = 0;
                            if !cell.in_current_month {
                                app.calendar_view_year = cell.ymd.year;
                                app.calendar_view_month = cell.ymd.month;
                            }
                            app.redraw_calendar(None);
                        }
                        CalPostAction::None
                    }
                    CalendarHit::ReminderToggle(_) => {
                        if let Some(id) = clicked_rem_id {
                            app.calendar_notes.toggle_done_by_id(app.calendar_selected, id);
                        }
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::ReminderView(_) => {
                        if let Some(rem) = clicked_rem {
                            let is_dbl = app
                                .calendar_last_note_click
                                .map(|(lid, t)| lid == rem.id && t.elapsed().as_millis() <= 400)
                                .unwrap_or(false);
                            if is_dbl {
                                app.copy_note_text(&rem.text);
                                app.calendar_last_note_click = None;
                            } else {
                                app.calendar_expanded_note_id = Some(rem.id);
                                app.calendar_last_note_click = Some((rem.id, Instant::now()));
                            }
                        }
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::ReminderEdit(_) => {
                        if let Some(rem) = clicked_rem {
                            app.start_editing_note(&rem);
                        }
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::ReminderDelete(_) => {
                        if let Some(id) = clicked_rem_id {
                            if app.calendar_expanded_note_id == Some(id) {
                                app.calendar_expanded_note_id = None;
                            }
                            if app.calendar_editing_note_id == Some(id) {
                                app.calendar_editing_note_id = None;
                                app.calendar_note_editing = false;
                                app.calendar_note_draft.clear();
                            }
                            app.calendar_notes.remove_by_id(app.calendar_selected, id);
                        }
                        app.calendar_hover = CalendarHit::None;
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::NoteViewBody => {
                        if let Some(eid) = app.calendar_expanded_note_id {
                            let is_dbl = app
                                .calendar_last_note_click
                                .map(|(lid, t)| lid == eid && t.elapsed().as_millis() <= 420)
                                .unwrap_or(false);
                            if is_dbl {
                                if let Some(txt) = app
                                    .calendar_notes
                                    .list(app.calendar_selected)
                                    .iter()
                                    .find(|r| r.id == eid)
                                    .map(|r| r.text.clone())
                                {
                                    app.copy_note_text(&txt);
                                }
                                app.calendar_last_note_click = None;
                            } else {
                                app.calendar_last_note_click = Some((eid, Instant::now()));
                            }
                        }
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::NoteViewCopy => {
                        if let Some(eid) = app.calendar_expanded_note_id {
                            if let Some(txt) = app
                                .calendar_notes
                                .list(app.calendar_selected)
                                .iter()
                                .find(|r| r.id == eid)
                                .map(|r| r.text.clone())
                            {
                                app.copy_note_text(&txt);
                            }
                        }
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::NoteViewEdit => {
                        if let Some(eid) = app.calendar_expanded_note_id {
                            if let Some(rem) = app
                                .calendar_notes
                                .list(app.calendar_selected)
                                .iter()
                                .find(|r| r.id == eid)
                                .cloned()
                            {
                                app.start_editing_note(&rem);
                            }
                        }
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::NoteViewBack => {
                        app.calendar_expanded_note_id = None;
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::NoteBox => {
                        if !app.calendar_note_editing {
                            app.calendar_note_draft.clear();
                            app.calendar_editing_note_id = None;
                            app.calendar_note_editing = true;
                        }
                        app.calendar_note_select_all = false;
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::ReminderTimeChip => {
                        app.calendar_time_picker_open = !app.calendar_time_picker_open;
                        if app.calendar_time_picker_open && app.calendar_picked_time.is_none() {
                            app.calendar_picked_time = Some(DockApp::default_picked_time());
                        }
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::NoteSend => {
                        if !app.calendar_note_draft.trim().is_empty() {
                            app.commit_calendar_note_draft();
                            app.calendar_rem_scroll = 0;
                        } else if !app.calendar_note_editing {
                            app.calendar_note_editing = true;
                        }
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::TimeClear => {
                        app.calendar_picked_time = None;
                        app.calendar_time_picker_open = false;
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::TimeQuick(mins) => {
                        let (ty, tm, td, _, hh, mm, _) = sysinfo::read_local_datetime();
                        let today = Ymd { year: ty, month: tm, day: td };
                        let (next_ymd, nh, nm) =
                            add_minutes_to_datetime(today, hh as u8, mm as u8, mins);
                        if app.calendar_selected == today && next_ymd != today {
                            app.calendar_selected = next_ymd;
                        }
                        app.calendar_picked_time = Some((nh, nm));
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::TimeHourMinus => {
                        app.adjust_picked_time(-60);
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::TimeHourPlus => {
                        app.adjust_picked_time(60);
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::TimeMinMinus => {
                        app.adjust_picked_time(-5);
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::TimeMinPlus => {
                        app.adjust_picked_time(5);
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::TimeDone => {
                        app.calendar_time_picker_open = false;
                        if !app.calendar_note_editing {
                            app.calendar_note_editing = true;
                        }
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::FocusAutoDnd => {
                        app.focus_auto_dnd = !app.focus_auto_dnd;
                        app.save_settings();
                        if app.focus_timer.running {
                            if app.focus_auto_dnd {
                                let cur_dnd = sysinfo::read_dnd_state();
                                app.focus_timer.prev_dnd_before_focus = Some(cur_dnd);
                                if !cur_dnd {
                                    app.sys.dnd_on = sysinfo::set_dnd_state(true);
                                }
                            } else if let Some(prev_dnd) =
                                app.focus_timer.prev_dnd_before_focus.take()
                            {
                                app.sys.dnd_on = sysinfo::set_dnd_state(prev_dnd);
                            }
                            app.redraw_dock();
                        }
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::FocusMinus => {
                        app.focus_timer.adjust_mins(-5);
                        app.redraw_calendar(None);
                        app.redraw_dock();
                        CalPostAction::None
                    }
                    CalendarHit::FocusPlus => {
                        app.focus_timer.adjust_mins(5);
                        app.redraw_calendar(None);
                        app.redraw_dock();
                        CalPostAction::None
                    }
                    CalendarHit::FocusStartPause => {
                        if app.focus_timer.running {
                            app.focus_timer.running = false;
                            if let Some(prev_dnd) = app.focus_timer.prev_dnd_before_focus.take() {
                                app.sys.dnd_on = sysinfo::set_dnd_state(prev_dnd);
                            }
                        } else {
                            if app.focus_timer.remaining_secs == 0 {
                                app.focus_timer.reset();
                            }
                            app.focus_timer.finished_ticks = 0;
                            app.focus_timer.running = true;
                            if app.focus_auto_dnd {
                                let cur_dnd = sysinfo::read_dnd_state();
                                app.focus_timer.prev_dnd_before_focus = Some(cur_dnd);
                                if !cur_dnd {
                                    app.sys.dnd_on = sysinfo::set_dnd_state(true);
                                }
                            }
                        }
                        app.redraw_calendar(None);
                        app.redraw_dock();
                        CalPostAction::None
                    }
                    CalendarHit::FocusReset => {
                        if let Some(prev_dnd) = app.focus_timer.prev_dnd_before_focus.take() {
                            app.sys.dnd_on = sysinfo::set_dnd_state(prev_dnd);
                        }
                        app.focus_timer.reset();
                        app.redraw_calendar(None);
                        app.redraw_dock();
                        CalPostAction::None
                    }
                    CalendarHit::Toggle24h => {
                        app.clock_fmt.use_24h = !app.clock_fmt.use_24h;
                        app.apply_clock_format_change();
                        CalPostAction::None
                    }
                    CalendarHit::ToggleSeconds => {
                        app.clock_fmt.show_seconds = !app.clock_fmt.show_seconds;
                        app.apply_clock_format_change();
                        CalPostAction::None
                    }
                    CalendarHit::ToggleDay => {
                        app.clock_fmt.show_day = !app.clock_fmt.show_day;
                        app.apply_clock_format_change();
                        CalPostAction::None
                    }
                    CalendarHit::ToggleYear => {
                        app.clock_fmt.show_year = !app.clock_fmt.show_year;
                        app.apply_clock_format_change();
                        CalPostAction::None
                    }
                    CalendarHit::DateFmt(fmt_idx) => {
                        app.clock_fmt.date_fmt = fmt_idx.min(4);
                        app.apply_clock_format_change();
                        CalPostAction::None
                    }
                    CalendarHit::ToggleRemPopups => {
                        app.reminder_popups = !app.reminder_popups;
                        app.save_settings();
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::ToggleRemChime => {
                        app.reminder_chime = !app.reminder_chime;
                        app.save_settings();
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::RemPos(pos) => {
                        app.reminder_pos = pos.min(2);
                        app.save_settings();
                        app.redraw_calendar(None);
                        if app.rem_open {
                            app.sync_reminder_window();
                        }
                        CalPostAction::None
                    }
                    CalendarHit::RemSnooze(mins) => {
                        app.reminder_snooze_mins = mins;
                        app.save_settings();
                        app.redraw_calendar(None);
                        if app.rem_open {
                            app.redraw_reminder();
                        }
                        CalPostAction::None
                    }
                    CalendarHit::OpenDateTimeSettings => {
                        app.close_calendar();
                        CalPostAction::OpenUri("ms-settings:dateandtime")
                    }
                    CalendarHit::OpenNotifSettings => {
                        app.close_calendar();
                        CalPostAction::OpenUri("ms-settings:notifications")
                    }
                    CalendarHit::ToolCalc => {
                        app.calendar_page = CalendarPage::Calc;
                        app.calendar_hover = CalendarHit::None;
                        app.calc_copied_until = None;
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::ToolColorPicker => {
                        let dock_h = app.dock_hwnd;
                        app.close_calendar();
                        CalPostAction::StartColorPicker(dock_h)
                    }
                    CalendarHit::ToolQuickSnip => {
                        app.close_calendar();
                        CalPostAction::OpenUri("ms-screenclip:")
                    }
                    CalendarHit::CalcBack => {
                        app.calendar_page = CalendarPage::Main;
                        app.calendar_hover = CalendarHit::None;
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::CalcCopyResult => {
                        if let Some(res) = tools::eval_calc_input(&app.calc_expr) {
                            write_clipboard_text(hwnd, &res);
                            app.calc_copied_until =
                                Some(Instant::now() + std::time::Duration::from_millis(1400));
                            app.redraw_calendar(None);
                        }
                        CalPostAction::None
                    }
                    CalendarHit::CalcKey(idx) => {
                        app.calc_copied_until = None;
                        match idx {
                            0 => app.calc_expr.clear(),
                            1 => {
                                app.calc_expr.pop();
                            }
                            2 => {
                                let opens = app.calc_expr.chars().filter(|&c| c == '(').count();
                                let closes = app.calc_expr.chars().filter(|&c| c == ')').count();
                                let last_is_num_or_close = app
                                    .calc_expr
                                    .trim_end()
                                    .chars()
                                    .last()
                                    .is_some_and(|c| c.is_ascii_digit() || c == ')' || c == '%');
                                if opens > closes && last_is_num_or_close {
                                    app.calc_expr.push(')');
                                } else {
                                    app.calc_expr.push('(');
                                }
                            }
                            19 => {
                                if let Some(res) = tools::eval_calc_input(&app.calc_expr) {
                                    app.calc_expr = res;
                                }
                            }
                            other => {
                                const TOK: [&str; 20] = [
                                    "", "", "", "/", "7", "8", "9", "*", "4", "5", "6", "-",
                                    "1", "2", "3", "+", "0", ".", "%", "",
                                ];
                                if app.calc_expr.len() < 64 {
                                    app.calc_expr.push_str(TOK[other]);
                                }
                            }
                        }
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                    CalendarHit::None => {
                        app.redraw_calendar(None);
                        CalPostAction::None
                    }
                }
            })
            .unwrap_or(CalPostAction::None);

            match act {
                CalPostAction::NativeNotifications => winkey::trigger_calendar(),
                CalPostAction::OpenUri(uri) => apps::launch_path(uri),
                CalPostAction::StartColorPicker(dock_h) => {
                    tools::start_color_picker(dock_h, WM_COLOR_PICKED);
                }
                CalPostAction::None => {}
            }
            return 0;
        }

        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn ai_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            if ((wparam as u32) & 0xFFFF) == WA_INACTIVE {
                with_app(|app| {
                    if !app.should_ignore_spurious_deactivate(hwnd, lparam as HWND) {
                        app.close_ai();
                    }
                });
            }
            return 0;
        }

        WM_AI_BADGES_READY => {
            with_app(|app| {
                app.ai_cli_scan_started = false;
                let prev_auth = app.ai_auth;
                let prev_cli = app.ai_cli_installed;
                app.refresh_ai_auth_badges();
                if app.ai_open && (app.ai_auth != prev_auth || app.ai_cli_installed != prev_cli) {
                    app.redraw_ai(None);
                }
            });
            return 0;
        }

        WM_AI_READY => {
            let drained: Vec<(usize, ProviderQuota)> = latest_ai_slot()
                .lock()
                .map(|mut g| std::mem::take(&mut *g))
                .unwrap_or_default();
            with_app(|app| {
                let mut changed = false;
                let mut any_ok = false;
                let mut low_alert: Option<String> = None;
                for (gen, mut q) in drained {
                    let idx = q.provider.idx();
                    if gen == app.ai_gen[idx] {
                        if q.connected && !q.bars.is_empty() {
                            aimonitor::apply_session_deltas(&app.ai_quotas[idx], &mut q);
                            any_ok = true;
                            if app.ai_cfg.enabled[idx] && !app.ai_cfg.collapsed[idx] && low_alert.is_none() {
                                for bar in &q.bars {
                                    if let Some(rem) = bar.rem_pct {
                                        if rem > 0.5 && rem <= 15.0 {
                                            let ts = bar.reset_at_unix.unwrap_or(0);
                                            let pid = idx as u8;
                                            let already = app.ai_low_notified.iter().any(|(pi, lbl, t)| {
                                                *pi == pid && *t == ts && lbl == &bar.label
                                            });
                                            if !already {
                                                if app.ai_low_notified.len() >= 16 {
                                                    app.ai_low_notified.remove(0);
                                                }
                                                app.ai_low_notified.push((pid, bar.label.clone(), ts));
                                                let tag = match q.provider {
                                                    AiProvider::Codex => "Codex",
                                                    AiProvider::Antigravity => "AGY",
                                                    AiProvider::Claude => "Claude",
                                                    AiProvider::Grok => "Grok",
                                                };
                                                low_alert = Some(format!(
                                                    "{tag} · {} {}% left",
                                                    bar.label,
                                                    rem.round() as i32
                                                ));
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        app.ai_quotas[idx] = q;
                        changed = true;
                    }
                }
                if any_ok {
                    aimonitor::save_cached_quotas(&app.ai_quotas);
                }
                if changed {
                    let (low_pct, tip) = aimonitor::dock_ai_summary(&app.ai_cfg, &app.ai_quotas);
                    app.ai_lowest_pct = low_pct;
                    app.ai_tooltip_cache = tip;
                    let max_sc = ai_max_scroll(&app.ai_cfg, &app.ai_quotas);
                    app.ai_scroll = app.ai_scroll.min(max_sc);
                    if app.ai_open {
                        app.redraw_ai(None);
                    } else if let Some(label) = low_alert {
                        app.show_osd(OsdKind::AiQuota { label, low: true }, 2400);
                    }
                    if app.dock_shown {
                        app.redraw_dock();
                    }
                }
            });
            return 0;
        }

        WM_KEYDOWN => {
            let vk = wparam as u16;
            with_app(|app| {
                if app.ai_page == AiPage::GrokConfig && app.grok_field != GrokField::None {
                    match vk {
                        VK_ESCAPE => {
                            app.grok_field = GrokField::None;
                            app.redraw_ai(None);
                        }
                        VK_BACK => {
                            let buf = match app.grok_field {
                                GrokField::TeamId => &mut app.grok_team_draft,
                                GrokField::MgmtKey => &mut app.grok_key_draft,
                                GrokField::None => return,
                            };
                            if buf.pop().is_some() {
                                app.redraw_ai(None);
                            }
                        }
                        VK_RETURN => {
                            if app.grok_field == GrokField::TeamId {
                                app.grok_field = GrokField::MgmtKey;
                                app.redraw_ai(None);
                            } else {
                                let t = app.grok_team_draft.trim().to_string();
                                let k = app.grok_key_draft.trim().to_string();
                                if !t.is_empty() && !k.is_empty() {
                                    app.ai_cfg.xai_team_id = t;
                                    app.ai_cfg.xai_mgmt_key = k;
                                    app.ai_cfg.enabled[AiProvider::Grok.idx()] = true;
                                    aimonitor::save_config(&app.ai_cfg);
                                    app.refresh_ai_auth_badges();
                                    app.grok_field = GrokField::None;
                                    app.ai_page = AiPage::Monitor;
                                    app.ai_scroll = 0;
                                    app.ai_hover = AiHit::None;
                                    if !app.refresh_ai_providers(true) {
                                        app.redraw_ai(None);
                                    }
                                }
                            }
                        }
                        0x56 if (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0 => {
                            if let Some(clip) = read_clipboard_text(hwnd) {
                                let buf = match app.grok_field {
                                    GrokField::TeamId => &mut app.grok_team_draft,
                                    GrokField::MgmtKey => &mut app.grok_key_draft,
                                    GrokField::None => return,
                                };
                                for c in clip.trim().chars() {
                                    if buf.len() >= 160 {
                                        break;
                                    }
                                    if c > ' ' && c != '\x7F' {
                                        buf.push(c);
                                    }
                                }
                                app.redraw_ai(None);
                            }
                        }
                        _ => {}
                    }
                } else if vk == VK_ESCAPE {
                    match app.ai_page {
                        AiPage::GrokConfig => {
                            app.ai_page = AiPage::Setup;
                            app.grok_field = GrokField::None;
                            app.ai_hover = AiHit::None;
                            app.redraw_ai(None);
                        }
                        AiPage::Setup if app.ai_cfg.any_enabled() => {
                            app.ai_page = AiPage::Monitor;
                            app.ai_scroll = 0;
                            app.ai_hover = AiHit::None;
                            if !app.refresh_ai_providers(false) {
                                app.redraw_ai(None);
                            }
                        }
                        _ => app.close_ai(),
                    }
                }
            });
            return 0;
        }

        WM_CHAR => {
            let ch = wparam as u32;
            if ch > 0x20 && ch != 0x7F {
                if let Some(c) = char::from_u32(ch) {
                    with_app(|app| {
                        if app.ai_page == AiPage::GrokConfig {
                            let buf = match app.grok_field {
                                GrokField::TeamId => &mut app.grok_team_draft,
                                GrokField::MgmtKey => &mut app.grok_key_draft,
                                GrokField::None => return,
                            };
                            if buf.len() < 160 {
                                buf.push(c);
                                app.redraw_ai(None);
                            }
                        }
                    });
                }
            }
            return 0;
        }

        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as u16 as i16) as i32;
            with_app(|app| {
                if app.ai_page == AiPage::Monitor {
                    let max_sc = ai_max_scroll(&app.ai_cfg, &app.ai_quotas);
                    let next = if delta > 0 {
                        app.ai_scroll.saturating_sub(1)
                    } else {
                        (app.ai_scroll + 1).min(max_sc)
                    };
                    if next != app.ai_scroll {
                        app.ai_scroll = next;
                        app.redraw_ai(None);
                    }
                }
            });
            return 0;
        }

        WM_MOUSEMOVE => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            with_app(|app| {
                if !app.tracking_ai_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    app.tracking_ai_mouse = true;
                }
                let h = ai_popup_hit_test(
                    x,
                    y,
                    app.ai_page,
                    &app.ai_cfg,
                    &app.ai_quotas,
                    app.ai_scroll,
                );
                if h != app.ai_hover {
                    app.ai_hover = h;
                    app.redraw_ai(None);
                }
            });
            return 0;
        }

        WM_MOUSELEAVE => {
            with_app(|app| {
                app.tracking_ai_mouse = false;
                if app.ai_hover != AiHit::None {
                    app.ai_hover = AiHit::None;
                    if app.ai_open {
                        app.redraw_ai(None);
                    }
                }
            });
            return 0;
        }

        WM_SETCURSOR => {
            let interactive =
                with_app_ref(|app| app.ai_hover != AiHit::None).unwrap_or(false);
            let cur = LoadCursorW(null_mut(), if interactive { IDC_HAND } else { IDC_ARROW });
            SetCursor(cur);
            return 1;
        }

        WM_LBUTTONUP => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            let mut launch_login: Option<AiProvider> = None;
            with_app(|app| {
                let hit = ai_popup_hit_test(
                    x,
                    y,
                    app.ai_page,
                    &app.ai_cfg,
                    &app.ai_quotas,
                    app.ai_scroll,
                );
                match hit {
                    AiHit::RefreshBtn => {
                        let _ = app.refresh_ai_providers(true);
                    }
                    AiHit::SetupBtn => {
                        app.refresh_ai_auth_badges();
                        app.ai_page = AiPage::Setup;
                        app.ai_hover = AiHit::None;
                        app.redraw_ai(None);
                    }
                    AiHit::BackBtn => {
                        let mut redrawn = false;
                        match app.ai_page {
                            AiPage::GrokConfig => {
                                app.ai_page = AiPage::Setup;
                                app.grok_field = GrokField::None;
                            }
                            AiPage::Setup if app.ai_cfg.any_enabled() => {
                                app.ai_page = AiPage::Monitor;
                                app.ai_scroll = 0;
                                redrawn = app.refresh_ai_providers(false);
                            }
                            _ => {}
                        }
                        app.ai_hover = AiHit::None;
                        if !redrawn {
                            app.redraw_ai(None);
                        }
                    }
                    AiHit::DoneSetupBtn => {
                        if app.ai_cfg.any_enabled() {
                            app.ai_page = AiPage::Monitor;
                            app.ai_scroll = 0;
                            app.ai_hover = AiHit::None;
                            if !app.refresh_ai_providers(false) {
                                app.redraw_ai(None);
                            }
                        }
                    }
                    AiHit::ToggleCollapse(p) => {
                        let idx = p.idx();
                        let now_collapsed = !app.ai_cfg.collapsed[idx];
                        app.ai_cfg.collapsed[idx] = now_collapsed;
                        aimonitor::save_config(&app.ai_cfg);
                        let (low_pct, tip) = aimonitor::dock_ai_summary(&app.ai_cfg, &app.ai_quotas);
                        app.ai_lowest_pct = low_pct;
                        app.ai_tooltip_cache = tip;
                        if app.dock_shown {
                            app.redraw_dock();
                        }
                        if now_collapsed {
                            app.ai_quotas[idx].loading = false;
                            let max_sc = ai_max_scroll(&app.ai_cfg, &app.ai_quotas);
                            app.ai_scroll = app.ai_scroll.min(max_sc);
                            app.redraw_ai(None);
                        } else if !app.refresh_ai_providers(false) {
                            app.redraw_ai(None);
                        }
                    }
                    AiHit::ToggleDockDot => {
                        app.ai_cfg.show_dock_dot = !app.ai_cfg.show_dock_dot;
                        aimonitor::save_config(&app.ai_cfg);
                        let (low_pct, tip) = aimonitor::dock_ai_summary(&app.ai_cfg, &app.ai_quotas);
                        app.ai_lowest_pct = low_pct;
                        app.ai_tooltip_cache = tip;
                        app.redraw_ai(None);
                        if app.dock_shown {
                            app.redraw_dock();
                        }
                    }
                    AiHit::ToggleShowDelta => {
                        app.ai_cfg.show_delta = !app.ai_cfg.show_delta;
                        aimonitor::save_config(&app.ai_cfg);
                        app.redraw_ai(None);
                    }
                    AiHit::ToggleShowPace => {
                        app.ai_cfg.show_pace = !app.ai_cfg.show_pace;
                        aimonitor::save_config(&app.ai_cfg);
                        app.redraw_ai(None);
                    }
                    AiHit::SetupToggle(p) => {
                        let next = !app.ai_cfg.enabled[p.idx()];
                        app.ai_cfg.enabled[p.idx()] = next;
                        aimonitor::save_config(&app.ai_cfg);
                        if !next {
                            app.ai_quotas[p.idx()] = ProviderQuota::empty(p);
                        }
                        let (low_pct, tip) = aimonitor::dock_ai_summary(&app.ai_cfg, &app.ai_quotas);
                        app.ai_lowest_pct = low_pct;
                        app.ai_tooltip_cache = tip;
                        app.redraw_ai(None);
                        if app.dock_shown {
                            app.redraw_dock();
                        }
                    }
                    AiHit::SetupAction(p) => {
                        if p == AiProvider::Grok {
                            app.grok_team_draft = app.ai_cfg.xai_team_id.clone();
                            app.grok_key_draft = app.ai_cfg.xai_mgmt_key.clone();
                            app.grok_field = GrokField::TeamId;
                            app.ai_page = AiPage::GrokConfig;
                            app.ai_hover = AiHit::None;
                            app.redraw_ai(None);
                        } else {
                            app.ai_cfg.enabled[p.idx()] = true;
                            aimonitor::save_config(&app.ai_cfg);
                            launch_login = Some(p);
                            app.close_ai();
                        }
                    }
                    AiHit::CardLogin(p) => {
                        if p == AiProvider::Grok {
                            app.grok_team_draft = app.ai_cfg.xai_team_id.clone();
                            app.grok_key_draft = app.ai_cfg.xai_mgmt_key.clone();
                            app.grok_field = GrokField::TeamId;
                            app.ai_page = AiPage::GrokConfig;
                            app.ai_hover = AiHit::None;
                            app.redraw_ai(None);
                        } else {
                            launch_login = Some(p);
                            app.close_ai();
                        }
                    }
                    AiHit::GrokOpenConsole => {
                        launch_login = Some(AiProvider::Grok);
                        app.close_ai();
                    }
                    AiHit::GrokTeamField => {
                        app.grok_field = GrokField::TeamId;
                        app.redraw_ai(None);
                    }
                    AiHit::GrokKeyField => {
                        app.grok_field = GrokField::MgmtKey;
                        app.redraw_ai(None);
                    }
                    AiHit::GrokSaveBtn => {
                        let t = app.grok_team_draft.trim().to_string();
                        let k = app.grok_key_draft.trim().to_string();
                        if !t.is_empty() && !k.is_empty() {
                            app.ai_cfg.xai_team_id = t;
                            app.ai_cfg.xai_mgmt_key = k;
                            app.ai_cfg.enabled[AiProvider::Grok.idx()] = true;
                            aimonitor::save_config(&app.ai_cfg);
                            app.refresh_ai_auth_badges();
                            app.grok_field = GrokField::None;
                            app.ai_page = AiPage::Monitor;
                            app.ai_scroll = 0;
                            app.ai_hover = AiHit::None;
                            if !app.refresh_ai_providers(true) {
                                app.redraw_ai(None);
                            }
                        }
                    }
                    AiHit::None => {}
                }
            });
            if let Some(p) = launch_login {
                aimonitor::launch_provider_login(p);
            }
            return 0;
        }

        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn usage_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            if ((wparam as u32) & 0xFFFF) == WA_INACTIVE {
                with_app(|app| {
                    if !app.should_ignore_spurious_deactivate(hwnd, lparam as HWND) {
                        app.close_usage();
                    }
                });
            }
            return 0;
        }
        WM_KEYDOWN => {
            if wparam as u16 == VK_ESCAPE {
                with_app(|app| app.close_usage());
            }
            return 0;
        }
        WM_MOUSEMOVE => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            with_app(|app| {
                if !app.tracking_usage_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    app.tracking_usage_mouse = true;
                }
                let h = usage_popup_hit_test(x, y);
                if h != app.usage_hover {
                    app.usage_hover = h;
                    app.redraw_usage(None);
                }
            });
            return 0;
        }
        WM_MOUSELEAVE => {
            with_app(|app| {
                app.tracking_usage_mouse = false;
                if app.usage_hover != UsageHit::None {
                    app.usage_hover = UsageHit::None;
                    if app.usage_open {
                        app.redraw_usage(None);
                    }
                }
            });
            return 0;
        }
        WM_SETCURSOR => {
            let interactive =
                with_app_ref(|app| app.usage_hover != UsageHit::None).unwrap_or(false);
            let cur = LoadCursorW(null_mut(), if interactive { IDC_HAND } else { IDC_ARROW });
            SetCursor(cur);
            return 1;
        }
        WM_LBUTTONUP => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            with_app(|app| {
                if usage_popup_hit_test(x, y) == UsageHit::ResetBtn {
                    app.screentime.reset_today();
                    app.redraw_usage(None);
                }
            });
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn opt_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            if ((wparam as u32) & 0xFFFF) == WA_INACTIVE {
                with_app(|app| {
                    if !app.should_ignore_spurious_deactivate(hwnd, lparam as HWND) {
                        app.close_optimizer();
                    }
                });
            }
            return 0;
        }
        WM_KEYDOWN => {
            if wparam as u16 == VK_ESCAPE {
                with_app(|app| {
                    if app.opt_page == OptPage::Settings {
                        app.opt_page = OptPage::Main;
                        app.opt_hover = OptHit::None;
                        app.redraw_optimizer(None);
                    } else {
                        app.close_optimizer();
                    }
                });
            }
            return 0;
        }
        WM_MOUSEMOVE => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            with_app(|app| {
                if !app.tracking_opt_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    app.tracking_opt_mouse = true;
                }
                let h = optimizer_popup_hit_test(x, y, app.opt_page, &app.opt_top_apps);
                if h != app.opt_hover {
                    app.opt_hover = h;
                    app.redraw_optimizer(None);
                }
            });
            return 0;
        }
        WM_MOUSELEAVE => {
            with_app(|app| {
                app.tracking_opt_mouse = false;
                if app.opt_hover != OptHit::None {
                    app.opt_hover = OptHit::None;
                    if app.opt_open {
                        app.redraw_optimizer(None);
                    }
                }
            });
            return 0;
        }
        WM_SETCURSOR => {
            let interactive =
                with_app_ref(|app| app.opt_hover != OptHit::None).unwrap_or(false);
            let cur = LoadCursorW(null_mut(), if interactive { IDC_HAND } else { IDC_ARROW });
            SetCursor(cur);
            return 1;
        }
        WM_LBUTTONUP => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            let mut launch_tm = false;
            with_app(|app| {
                let hit = optimizer_popup_hit_test(x, y, app.opt_page, &app.opt_top_apps);
                match hit {
                    OptHit::CloseBtn => app.close_optimizer(),
                    OptHit::TaskMgrBtn => {
                        app.close_optimizer();
                        launch_tm = true;
                    }
                    OptHit::SettingsBtn => {
                        app.opt_page = OptPage::Settings;
                        app.opt_hover = OptHit::None;
                        app.redraw_optimizer(None);
                    }
                    OptHit::BackBtn | OptHit::SettingsDone => {
                        app.opt_page = OptPage::Main;
                        app.opt_hover = OptHit::None;
                        app.redraw_optimizer(None);
                    }
                    OptHit::PowerMode(m) => {
                        if optimizer::set_power_mode(m) {
                            let (act, eff) = optimizer::read_power_mode();
                            app.opt_power_actual = act;
                            app.opt_power_effective = eff;
                            app.opt_status_msg = format!("Power Mode -> {}", m.label());
                            app.opt_status_is_result = true;
                        } else {
                            app.opt_status_msg = "Power Mode locked by Windows policy".to_string();
                            app.opt_status_is_result = false;
                        }
                        app.redraw_optimizer(None);
                    }
                    OptHit::SortRam => {
                        app.opt_sort_by = OptSortBy::Ram;
                        app.refresh_optimizer_data();
                        app.redraw_optimizer(None);
                    }
                    OptHit::SortCpu => {
                        app.opt_sort_by = OptSortBy::Cpu;
                        app.refresh_optimizer_data();
                        app.redraw_optimizer(None);
                    }
                    OptHit::AppEco(i) => {
                        if let Some(target) = app.opt_top_apps.get(i).cloned() {
                            let now_eco = app.optimizer.toggle_app_eco(
                                &target.exe_lower,
                                &target.pids,
                                app.opt_timer_throttle,
                            );
                            app.opt_status_msg = if now_eco {
                                format!("{} -> Eco Mode (E-cores)", target.name)
                            } else {
                                format!("{} restored to normal speed", target.name)
                            };
                            app.opt_status_is_result = true;
                            app.refresh_optimizer_data();
                            app.redraw_optimizer(None);
                        }
                    }
                    OptHit::AppTrim(i) => {
                        if let Some(target) = app.opt_top_apps.get(i).cloned() {
                            let mb = app.optimizer.trim_app(&target.pids);
                            app.opt_status_msg = if mb >= 1.0 {
                                format!("Trimmed {:.0} MB idle RAM from {}", mb, target.name)
                            } else {
                                format!("Trimmed cold working set of {}", target.name)
                            };
                            app.opt_status_is_result = true;
                            app.refresh_optimizer_data();
                            app.redraw_optimizer(None);
                        }
                    }
                    OptHit::AppClose(i) => {
                        if let Some(target) = app.opt_top_apps.get(i).cloned() {
                            let closed = OptimizerEngine::graceful_close_app(&target.pids);
                            app.opt_status_msg = if closed > 0 {
                                format!("Sent graceful close to {}", target.name)
                            } else {
                                format!("{} has no closable window (background app)", target.name)
                            };
                            app.opt_status_is_result = closed > 0;
                            app.refresh_optimizer_data();
                            app.redraw_optimizer(None);
                        }
                    }
                    OptHit::ConfirmOptimize => {
                        app.opt_status_msg = "Optimizing idle background apps...".to_string();
                        app.opt_status_is_result = false;
                        app.redraw_optimizer(None);
                        let opts = app.current_opt_options();
                        let rep = app.optimizer.optimize_all(app.last_external_fg_hwnd, &opts);
                        app.opt_status_msg = rep.summary_line();
                        app.opt_status_is_result = true;
                        app.refresh_optimizer_data();
                        app.redraw_optimizer(None);
                    }
                    OptHit::RestoreEco => {
                        let restored = app.optimizer.restore_all();
                        app.opt_status_msg = if restored > 0 {
                            format!("Restored {} process(es) to exact original state", restored)
                        } else {
                            "No background apps currently in Eco Mode".to_string()
                        };
                        app.opt_status_is_result = restored > 0;
                        app.refresh_optimizer_data();
                        app.redraw_optimizer(None);
                    }
                    OptHit::ToggleEco => {
                        app.opt_eco_mode = !app.opt_eco_mode;
                        app.save_settings();
                        app.redraw_optimizer(None);
                    }
                    OptHit::ToggleTimer => {
                        app.opt_timer_throttle = !app.opt_timer_throttle;
                        app.save_settings();
                        app.redraw_optimizer(None);
                    }
                    OptHit::ToggleTrim => {
                        app.opt_trim_ram = !app.opt_trim_ram;
                        app.save_settings();
                        app.redraw_optimizer(None);
                    }
                    OptHit::ToggleAutoRestore => {
                        app.opt_auto_restore = !app.opt_auto_restore;
                        app.save_settings();
                        app.redraw_optimizer(None);
                    }
                    OptHit::ToggleAutoEcoBat => {
                        app.opt_auto_eco_battery = !app.opt_auto_eco_battery;
                        if !app.opt_auto_eco_battery && app.auto_eco_battery_applied {
                            app.auto_eco_battery_applied = false;
                            if !app.auto_boost_fs_applied {
                                let _ = app.optimizer.restore_all();
                            }
                        }
                        app.save_settings();
                        app.redraw_optimizer(None);
                    }
                    OptHit::ToggleAutoBoostFs => {
                        app.opt_auto_boost_fullscreen = !app.opt_auto_boost_fullscreen;
                        if !app.opt_auto_boost_fullscreen && app.auto_boost_fs_applied {
                            app.auto_boost_fs_applied = false;
                            if !app.auto_eco_battery_applied {
                                let _ = app.optimizer.restore_all();
                            }
                        }
                        app.save_settings();
                        app.redraw_optimizer(None);
                    }
                    OptHit::ToggleCleanTemp => {
                        app.opt_clean_temp = !app.opt_clean_temp;
                        app.save_settings();
                        app.redraw_optimizer(None);
                    }
                    OptHit::None => {}
                }
            });
            if launch_tm {
                apps::launch_task_manager(true);
            }
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn osd_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        return MA_NOACTIVATE as LRESULT;
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn corner_clock_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
        WM_NCHITTEST => return HTTRANSPARENT as LRESULT,
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn rem_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,

        WM_MOUSEMOVE => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            with_app(|app| {
                if !app.tracking_rem_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    app.tracking_rem_mouse = true;
                }
                let h = reminder_popup_hit_test(x, y);
                if h != app.rem_hover {
                    app.rem_hover = h;
                    app.redraw_reminder();
                }
            });
            return 0;
        }

        WM_MOUSELEAVE => {
            with_app(|app| {
                app.tracking_rem_mouse = false;
                if app.rem_hover != ReminderPopupHit::None {
                    app.rem_hover = ReminderPopupHit::None;
                    if app.rem_open {
                        app.redraw_reminder();
                    }
                }
            });
            return 0;
        }

        WM_SETCURSOR => {
            let interactive =
                with_app_ref(|app| app.rem_hover != ReminderPopupHit::None).unwrap_or(false);
            let cur = LoadCursorW(null_mut(), if interactive { IDC_HAND } else { IDC_ARROW });
            SetCursor(cur);
            return 1;
        }

        WM_LBUTTONUP => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            with_app(|app| {
                let hit = reminder_popup_hit_test(x, y);
                let item_id = app.rem_item.as_ref().map(|r| r.id);
                match hit {
                    ReminderPopupHit::Done => {
                        if let Some(id) = item_id {
                            app.calendar_notes.mark_done_by_id(id);
                        }
                        app.close_reminder_alert();
                        if app.calendar_open {
                            app.redraw_calendar(None);
                        }
                    }
                    ReminderPopupHit::Snooze => {
                        if let Some(id) = item_id {
                            let (ty, tm, td, _, hh, mm, _) = sysinfo::read_local_datetime();
                            let today = Ymd { year: ty, month: tm, day: td };
                            let snooze = app.reminder_snooze_mins;
                            app.calendar_notes
                                .snooze_by_id(id, today, hh as u8, mm as u8, snooze);
                        }
                        app.close_reminder_alert();
                        if app.calendar_open {
                            app.redraw_calendar(None);
                        }
                    }
                    ReminderPopupHit::Close | ReminderPopupHit::Dismiss => {
                        app.close_reminder_alert();
                    }
                    ReminderPopupHit::None => {}
                }
            });
            return 0;
        }

        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn media_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => {
            // Pass clicks outside the active compact/expanded pill straight through to browser tabs underneath!
            let sx = (lparam as i32 & 0xFFFF) as i16 as i32;
            let sy = ((lparam as i32 >> 16) & 0xFFFF) as i16 as i32;
            let mut wr = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if GetWindowRect(hwnd, &mut wr) != 0 {
                let lx = to_logical_f32(sx - wr.left);
                let ly = to_logical_f32(sy - wr.top);
                let inside = with_app_ref(|app| {
                    let has_sub = app.current_media_subtitle().0.is_some();
                    let r = media_pill_active_rect(
                        app.media_expand_spring.pos,
                        app.media_drawer,
                        has_sub,
                        app.media_dock_edge,
                    );
                    lx >= r[0] && lx <= r[0] + r[2] && ly >= r[1] && ly <= r[1] + r[3]
                })
                .unwrap_or(false);
                return if inside {
                    HTCLIENT as LRESULT
                } else {
                    HTTRANSPARENT as LRESULT
                };
            }
            return HTTRANSPARENT as LRESULT;
        }

        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,

        WM_LBUTTONDOWN => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            let started_drag = with_app(|app| {
                let can_seek = app.media.duration_ms > 0;
                let has_sub = app.current_media_subtitle().0.is_some();
                match media_pill_hit_test(
                    x,
                    y,
                    app.media_expand_spring.pos,
                    can_seek,
                    app.media_drawer,
                    has_sub,
                    app.media_dock_edge,
                ) {
                    MediaPillHit::SeekBar => {
                        let frac = media_seek_frac_from_x(x);
                        let ms = (frac * app.media.duration_ms as f32).round() as u64;
                        app.media_seek_drag_ms = Some(ms);
                        app.redraw_media_pill();
                        true
                    }
                    MediaPillHit::SpeedSlider => {
                        let rate = media_speed_from_x(x, app.media_speed_max_f32());
                        app.media_speed_dragging = true;
                        app.media_speed_rate = rate;
                        app.media_pill_hover = MediaPillHit::SpeedSlider;
                        app.redraw_media_pill();
                        true
                    }
                    MediaPillHit::Body => {
                        let mut pt: POINT = std::mem::zeroed();
                        if GetCursorPos(&mut pt) != 0 {
                            app.media_pos_drag_start = Some((pt.x, pt.y));
                            app.media_pos_dragging = false;
                            true
                        } else {
                            false
                        }
                    }
                    _ => false,
                }
            })
            .unwrap_or(false);
            if started_drag {
                SetCapture(hwnd);
            }
            return 0;
        }

        WM_CAPTURECHANGED => {
            with_app(|app| {
                let was_drag = app.media_seek_drag_ms.take().is_some()
                    || app.media_speed_dragging
                    || app.media_pos_drag_start.take().is_some()
                    || app.media_pos_dragging;
                app.media_speed_dragging = false;
                app.media_pos_dragging = false;
                if was_drag && app.media_pill_shown {
                    let mut pt: POINT = std::mem::zeroed();
                    let mut wr: RECT = std::mem::zeroed();
                    let has_sub = app.current_media_subtitle().0.is_some();
                    let still_inside = if GetCursorPos(&mut pt) != 0 && GetWindowRect(hwnd, &mut wr) != 0 {
                        let lx = to_logical_f32(pt.x - wr.left);
                        let ly = to_logical_f32(pt.y - wr.top);
                        let r = media_pill_active_rect(
                            app.media_expand_spring.pos,
                            app.media_drawer,
                            has_sub,
                            app.media_dock_edge,
                        );
                        lx >= r[0] && lx <= r[0] + r[2] && ly >= r[1] && ly <= r[1] + r[3]
                    } else {
                        false
                    };
                    if !still_inside && app.media_drawer == MediaDrawerMode::Closed {
                        app.media_pill_hovered = false;
                        app.media_pill_hover = MediaPillHit::None;
                        app.media_expand_spring.set_target(0.0);
                        app.start_anim();
                    }
                    app.redraw_media_pill();
                }
            });
            return 0;
        }

        WM_MOUSEMOVE => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            with_app(|app| {
                if app.media_seek_drag_ms.is_some() && app.media.duration_ms > 0 {
                    let frac = media_seek_frac_from_x(x);
                    let ms = (frac * app.media.duration_ms as f32).round() as u64;
                    app.media_seek_drag_ms = Some(ms);
                    app.media_pill_hover = MediaPillHit::SeekBar;
                    app.redraw_media_pill();
                    return;
                }
                if app.media_speed_dragging {
                    let rate = media_speed_from_x(x, app.media_speed_max_f32());
                    if (rate - app.media_speed_rate).abs() >= 0.04 {
                        app.media_speed_rate = rate;
                        if media_bridge::is_connected_fresh() {
                            media_bridge::queue_command(media_bridge::BridgeCmd::SetRate(rate));
                        }
                        app.redraw_media_pill();
                    }
                    return;
                }
                if let Some((sx0, sy0)) = app.media_pos_drag_start {
                    let mut pt: POINT = std::mem::zeroed();
                    if GetCursorPos(&mut pt) != 0 {
                        if !app.media_pos_dragging
                            && ((pt.x - sx0).abs() + (pt.y - sy0).abs()) >= scale_px(6)
                        {
                            app.media_pos_dragging = true;
                            if app.media_drawer != MediaDrawerMode::Closed {
                                app.set_media_drawer(MediaDrawerMode::Closed);
                            }
                        }
                        if app.media_pos_dragging {
                            let mon = app.screen_rect;
                            let sw = (mon.right - mon.left).max(1);
                            let sh = (mon.bottom - mon.top).max(1);
                            let side_zone = scale_px(88);
                            let top_zone = scale_px(88);
                            let prev_edge = app.media_dock_edge;

                            let next_edge = if pt.x <= mon.left + side_zone && pt.y > mon.top + scale_px(58) {
                                1u8
                            } else if pt.x >= mon.right - side_zone && pt.y > mon.top + scale_px(58) {
                                2u8
                            } else if pt.y <= mon.top + top_zone {
                                0u8
                            } else {
                                prev_edge
                            };
                            app.media_dock_edge = next_edge;

                            let has_sub = app.current_media_subtitle().0.is_some();
                            let mw = scale_px(MEDIA_W);
                            let mh = scale_px(media_pill_canvas_h(app.media_drawer, has_sub));
                            if next_edge == 0 {
                                let pad = scale_px(8);
                                let usable_w = (sw - mw - pad * 2).max(1);
                                let raw_x = (pt.x - mw / 2) - (mon.left + pad);
                                let mut pct =
                                    ((raw_x as f32 / usable_w as f32).clamp(0.0, 1.0) * 1000.0).round()
                                        as u16;
                                // Subtle magnetic center detent on the top edge
                                if (pct as i32 - 500).abs() <= 18 {
                                    pct = 500;
                                }
                                app.media_top_x_pct = pct;
                            } else {
                                let pad_top = scale_px(12);
                                let pad_bot = scale_px(76);
                                let usable_h = (sh - mh - pad_top - pad_bot).max(1);
                                let raw_y = (pt.y - scale_px(32)) - (mon.top + pad_top);
                                let pct = ((raw_y as f32 / usable_h as f32).clamp(0.0, 1.0) * 1000.0)
                                    .round() as u16;
                                app.media_side_y_pct = pct;
                            }

                            if next_edge != prev_edge {
                                render::clear_media_glass_cache();
                                app.redraw_media_pill();
                            } else {
                                app.sync_media_pill_window();
                            }
                        }
                    }
                    return;
                }
                if !app.tracking_media_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    app.tracking_media_mouse = true;
                }
                if !app.media_pill_hovered {
                    app.media_pill_hovered = true;
                    app.media_expand_spring.set_target(1.0);
                    app.start_anim();
                }
                let can_seek = app.media.duration_ms > 0;
                let has_sub = app.current_media_subtitle().0.is_some();
                let h = media_pill_hit_test(
                    x,
                    y,
                    app.media_expand_spring.pos,
                    can_seek,
                    app.media_drawer,
                    has_sub,
                    app.media_dock_edge,
                );
                if h != app.media_pill_hover {
                    app.media_pill_hover = h;
                    app.redraw_media_pill();
                }
            });
            return 0;
        }

        WM_MOUSELEAVE => {
            with_app(|app| {
                app.tracking_media_mouse = false;
                if app.media_seek_drag_ms.is_some()
                    || app.media_speed_dragging
                    || app.media_pos_drag_start.is_some()
                    || app.media_pos_dragging
                {
                    return;
                }
                app.media_pill_hovered = false;
                app.media_pill_hover = MediaPillHit::None;
                if app.media_drawer == MediaDrawerMode::Closed {
                    app.media_expand_spring.set_target(0.0);
                    app.start_anim();
                }
                if app.media_pill_shown {
                    app.redraw_media_pill();
                }
            });
            return 0;
        }

        WM_SETCURSOR => {
            let (interactive, dragging_pos) = with_app_ref(|app| {
                let inter = (app.media_pill_hover != MediaPillHit::None
                    && (app.media_pill_hover != MediaPillHit::Body || app.media_click_focus))
                    || app.media_seek_drag_ms.is_some()
                    || app.media_speed_dragging;
                (inter, app.media_pos_dragging)
            })
            .unwrap_or((false, false));
            let cur = LoadCursorW(
                null_mut(),
                if dragging_pos {
                    IDC_SIZEALL
                } else if interactive {
                    IDC_HAND
                } else {
                    IDC_ARROW
                },
            );
            SetCursor(cur);
            return 1;
        }

        WM_LBUTTONUP => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            let (finished_drag, release_only) = with_app(|app| {
                if let Some(target_ms) = app.media_seek_drag_ms.take() {
                    let frac = media_seek_frac_from_x(x);
                    let final_ms = if app.media.duration_ms > 0 {
                        (frac * app.media.duration_ms as f32).round() as u64
                    } else {
                        target_ms
                    };
                    app.media.position_ms = final_ms;
                    app.media.pos_updated_ft = 0;
                    app.redraw_media_pill();
                    app.trigger_media_action(MediaAction::SeekMs(final_ms));
                    (true, false)
                } else if app.media_speed_dragging {
                    app.media_speed_dragging = false;
                    let rate = media_speed_from_x(x, app.media_speed_max_f32());
                    app.apply_media_speed(rate);
                    (true, false)
                } else if app.media_pos_drag_start.take().is_some() {
                    let was_moved = app.media_pos_dragging;
                    app.media_pos_dragging = false;
                    if was_moved {
                        app.save_settings();
                        app.redraw_media_pill();
                        (true, false)
                    } else {
                        (false, true)
                    }
                } else {
                    (false, false)
                }
            })
            .unwrap_or((false, false));
            if release_only {
                ReleaseCapture();
            }
            if finished_drag {
                ReleaseCapture();
                with_app(|app| {
                    let mut pt: POINT = std::mem::zeroed();
                    let mut wr: RECT = std::mem::zeroed();
                    let has_sub = app.current_media_subtitle().0.is_some();
                    let still_inside = if GetCursorPos(&mut pt) != 0 && GetWindowRect(hwnd, &mut wr) != 0 {
                        let lx = to_logical_f32(pt.x - wr.left);
                        let ly = to_logical_f32(pt.y - wr.top);
                        let r = media_pill_active_rect(
                            app.media_expand_spring.pos,
                            app.media_drawer,
                            has_sub,
                            app.media_dock_edge,
                        );
                        lx >= r[0] && lx <= r[0] + r[2] && ly >= r[1] && ly <= r[1] + r[3]
                    } else {
                        false
                    };
                    if !still_inside && app.media_drawer == MediaDrawerMode::Closed {
                        app.media_pill_hovered = false;
                        app.media_pill_hover = MediaPillHit::None;
                        app.media_expand_spring.set_target(0.0);
                        app.start_anim();
                        if app.media_pill_shown {
                            app.redraw_media_pill();
                        }
                    }
                });
                return 0;
            }

            with_app(|app| {
                let can_seek = app.media.duration_ms > 0;
                let has_sub = app.current_media_subtitle().0.is_some();
                let hit = media_pill_hit_test(
                    x,
                    y,
                    app.media_expand_spring.pos,
                    can_seek,
                    app.media_drawer,
                    has_sub,
                    app.media_dock_edge,
                );
                match hit {
                    MediaPillHit::SeekBar => {
                        let frac = media_seek_frac_from_x(x);
                        let target_ms = (frac * app.media.duration_ms as f32).round() as u64;
                        app.media.position_ms = target_ms;
                        app.media.pos_updated_ft = 0;
                        app.redraw_media_pill();
                        app.trigger_media_action(MediaAction::SeekMs(target_ms));
                    }
                    MediaPillHit::Prev => {
                        app.trigger_media_action(MediaAction::Prev);
                    }
                    MediaPillHit::PlayPause => {
                        app.media.playing = !app.media.playing;
                        if app.media.playing {
                            app.media_paused_since = None;
                            SetTimer(app.dock_hwnd, TIMER_MEDIA_EQ, 160, None);
                        } else {
                            app.media_paused_since = Some(Instant::now());
                            KillTimer(app.dock_hwnd, TIMER_MEDIA_EQ);
                        }
                        app.redraw_media_pill();
                        app.trigger_media_action(MediaAction::TogglePlayPause);
                    }
                    MediaPillHit::Next => {
                        app.trigger_media_action(MediaAction::Next);
                    }
                    MediaPillHit::Dismiss => {
                        app.set_media_drawer(MediaDrawerMode::Closed);
                        app.media_dismissed_title = Some(app.media.title.clone());
                        app.media_pill_hovered = false;
                        app.media_expand_spring.set_target(0.0);
                        app.media_reveal_spring.set_target(0.0);
                        app.start_anim();
                    }
                    MediaPillHit::SpeedBadge => {
                        let next = if app.media_drawer == MediaDrawerMode::Speed {
                            MediaDrawerMode::Closed
                        } else {
                            MediaDrawerMode::Speed
                        };
                        app.set_media_drawer(next);
                    }
                    MediaPillHit::SettingsBtn => {
                        let next = if app.media_drawer == MediaDrawerMode::Settings {
                            MediaDrawerMode::Closed
                        } else {
                            MediaDrawerMode::Settings
                        };
                        app.set_media_drawer(next);
                    }
                    MediaPillHit::PipBtn => {
                        if media_bridge::is_connected_fresh() {
                            if app.media_bridge.pip_active {
                                // Exiting PiP requires zero user gesture — runs silently!
                                media_bridge::queue_command(media_bridge::BridgeCmd::ExitPip);
                            } else {
                                // Entering PiP briefly activates the playing tab, sends genuine OS
                                // F20 into page_hook.js, and restores prior focus/minimize cleanly!
                                media_bridge::trigger_pip_enter_reliable(
                                    app.media.source_app.clone(),
                                    app.media.title.clone(),
                                    0,
                                );
                            }
                        } else {
                            app.set_media_drawer(MediaDrawerMode::Settings);
                        }
                    }
                    MediaPillHit::SpeedMaxCycle => {
                        app.media_speed_max_x10 = match app.media_speed_max_x10 {
                            20 => 30,
                            30 => 40,
                            40 => 50,
                            _ => 20,
                        };
                        let max_s = app.media_speed_max_f32();
                        if app.media_speed_rate > max_s {
                            app.apply_media_speed(max_s);
                        } else {
                            app.redraw_media_pill();
                        }
                        app.save_settings();
                    }
                    MediaPillHit::SpeedMinus => {
                        let next = (app.media_speed_rate - 0.25).max(0.5);
                        app.apply_media_speed(next);
                    }
                    MediaPillHit::SpeedPlus => {
                        let next = (app.media_speed_rate + 0.25).min(app.media_speed_max_f32());
                        app.apply_media_speed(next);
                    }
                    MediaPillHit::SpeedSlider => {
                        let rate = media_speed_from_x(x, app.media_speed_max_f32());
                        app.apply_media_speed(rate);
                    }
                    MediaPillHit::SpeedPreset(i) => {
                        let presets = media_speed_presets(app.media_speed_max_f32());
                        if let Some(&val) = presets.get(i as usize) {
                            app.apply_media_speed(val);
                        }
                    }
                    MediaPillHit::LyricsMode(m) => {
                        app.media_lyrics_mode = m.min(2);
                        app.media_lyrics_key.clear();
                        app.save_settings();
                        app.maybe_fetch_lyrics_for_current();
                        render::clear_media_glass_cache();
                        app.redraw_media_pill();
                    }
                    MediaPillHit::ToggleAutoPip => {
                        app.media_auto_pip = !app.media_auto_pip;
                        media_bridge::set_auto_pip_pref(app.media_auto_pip);
                        if media_bridge::is_connected_fresh() {
                            media_bridge::queue_command(media_bridge::BridgeCmd::SetAutoPip(
                                app.media_auto_pip,
                            ));
                        }
                        app.save_settings();
                        app.redraw_media_pill();
                    }
                    MediaPillHit::ToggleAmbientGlow => {
                        app.media_ambient_glow = !app.media_ambient_glow;
                        app.save_settings();
                        app.redraw_media_pill();
                    }
                    MediaPillHit::ToggleClickFocus => {
                        app.media_click_focus = !app.media_click_focus;
                        app.save_settings();
                        app.redraw_media_pill();
                    }
                    MediaPillHit::ToggleAlwaysShow => {
                        app.media_always_show = !app.media_always_show;
                        app.save_settings();
                        app.sync_media_pill_visibility();
                        app.redraw_media_pill();
                    }
                    MediaPillHit::SetupBridge => {
                        if let Some(dir) = media_bridge::extract_and_open_extension_folder() {
                            let _ = write_clipboard_text(app.dock_hwnd, &dir.to_string_lossy());
                        }
                    }
                    MediaPillHit::Body => {
                        if app.media_click_focus {
                            app.set_media_drawer(MediaDrawerMode::Closed);
                            if media_bridge::is_connected_fresh() {
                                media_bridge::queue_command(media_bridge::BridgeCmd::FocusTab);
                            }
                            let _ = apps::focus_media_source_window(
                                &app.media.source_app,
                                &app.media.title,
                            );
                        } else {
                            let next_t = if app.media_expand_spring.target > 0.5 { 0.0 } else { 1.0 };
                            app.media_expand_spring.set_target(next_t);
                            app.start_anim();
                        }
                    }
                    MediaPillHit::None => {}
                }
            });
            return 0;
        }

        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn power_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            let state = (wparam as u32) & 0xFFFF;
            if state == WA_INACTIVE {
                with_app(|app| {
                    if !app.should_ignore_spurious_deactivate(hwnd, lparam as HWND) {
                        app.close_power();
                    }
                });
            }
            return 0;
        }

        WM_KEYDOWN => {
            if wparam as u16 == VK_ESCAPE {
                with_app(|app| app.close_power());
            }
            return 0;
        }

        WM_LBUTTONDOWN => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            let start_br = with_app(|app| {
                if power_popup_hit_test(x, y) == PowerHit::Brightness {
                    app.brightness_dragging = true;
                    app.power_hover = PowerHit::Brightness;
                    let target = brightness_pct_from_x(x);
                    if let Some(applied) = sysinfo::set_brightness(target) {
                        app.sys.brightness_pct = Some(applied);
                        app.redraw_power(None);
                    }
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
            if start_br {
                SetCapture(hwnd);
            }
            return 0;
        }

        WM_CAPTURECHANGED => {
            with_app(|app| {
                app.brightness_dragging = false;
            });
            return 0;
        }

        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as u16 as i16) as i32;
            with_app(|app| {
                let cur = app.sys.brightness_pct.unwrap_or(100) as i32;
                let step = if delta > 0 { 5 } else { -5 };
                let next = (cur + step).clamp(0, 100) as u32;
                if let Some(applied) = sysinfo::set_brightness(next) {
                    app.sys.brightness_pct = Some(applied);
                    app.redraw_power(None);
                    app.show_osd(OsdKind::Brightness { pct: applied }, 1200);
                }
            });
            return 0;
        }

        WM_MOUSEMOVE => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            with_app(|app| {
                if !app.tracking_power_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    app.tracking_power_mouse = true;
                }
                if app.brightness_dragging {
                    let target = brightness_pct_from_x(x);
                    if app.sys.brightness_pct != Some(target) {
                        if let Some(applied) = sysinfo::set_brightness(target) {
                            app.sys.brightness_pct = Some(applied);
                            app.redraw_power(None);
                        }
                    }
                    return;
                }
                let h = power_popup_hit_test(x, y);
                if h != app.power_hover {
                    app.power_hover = h;
                    app.redraw_power(None);
                }
            });
            return 0;
        }

        WM_MOUSELEAVE => {
            with_app(|app| {
                app.tracking_power_mouse = false;
                if !app.brightness_dragging && app.power_hover != PowerHit::None {
                    app.power_hover = PowerHit::None;
                    if app.power_open {
                        app.redraw_power(None);
                    }
                }
            });
            return 0;
        }

        WM_SETCURSOR => {
            let interactive = with_app_ref(|app| {
                app.brightness_dragging || app.power_hover != PowerHit::None
            })
            .unwrap_or(false);
            let cur = LoadCursorW(null_mut(), if interactive { IDC_HAND } else { IDC_ARROW });
            SetCursor(cur);
            return 1;
        }

        WM_LBUTTONUP => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            let was_br = with_app(|app| {
                if app.brightness_dragging {
                    app.brightness_dragging = false;
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
            if was_br {
                ReleaseCapture();
                return 0;
            }
            enum PowerAction {
                None,
                Sleep,
                Lock,
                Hibernate,
                Restart,
                Shutdown,
                Settings,
            }
            let act = with_app(|app| match power_popup_hit_test(x, y) {
                PowerHit::Brightness => PowerAction::None,
                PowerHit::EnergySaver => {
                    let bat = app.sys.battery_pct.unwrap_or(100);
                    app.sys.energy_saver =
                        sysinfo::toggle_energy_saver(app.sys.energy_saver, app.sys.charging, bat);
                    app.redraw_power(None);
                    app.redraw_dock();
                    app.show_osd(OsdKind::EnergySaver { on: app.sys.energy_saver }, 1400);
                    PowerAction::None
                }
                PowerHit::NightLight => {
                    app.sys.night_light = sysinfo::toggle_night_light();
                    app.redraw_power(None);
                    app.show_osd(OsdKind::NightLight { on: app.sys.night_light }, 1400);
                    PowerAction::None
                }
                PowerHit::KeepAwake => {
                    let next = app.keep_awake.mode.next();
                    app.keep_awake.set_mode(next);
                    app.redraw_power(None);
                    app.show_osd(OsdKind::KeepAwake { label: app.keep_awake.osd_label() }, 1500);
                    PowerAction::None
                }
                PowerHit::Sleep => {
                    app.close_power();
                    PowerAction::Sleep
                }
                PowerHit::Lock => {
                    app.close_power();
                    PowerAction::Lock
                }
                PowerHit::Hibernate => {
                    app.close_power();
                    PowerAction::Hibernate
                }
                PowerHit::Restart => {
                    if app.power_confirm == Some(PowerHit::Restart) {
                        app.close_power();
                        PowerAction::Restart
                    } else {
                        app.power_confirm = Some(PowerHit::Restart);
                        app.redraw_power(None);
                        PowerAction::None
                    }
                }
                PowerHit::Shutdown => {
                    if app.power_confirm == Some(PowerHit::Shutdown) {
                        app.close_power();
                        PowerAction::Shutdown
                    } else {
                        app.power_confirm = Some(PowerHit::Shutdown);
                        app.redraw_power(None);
                        PowerAction::None
                    }
                }
                PowerHit::Settings => {
                    app.close_power();
                    PowerAction::Settings
                }
                PowerHit::None => {
                    if app.power_confirm.is_some() {
                        app.power_confirm = None;
                        app.redraw_power(None);
                    }
                    PowerAction::None
                }
            })
            .unwrap_or(PowerAction::None);

            match act {
                PowerAction::Sleep => {
                    SetSuspendState(0, 0, 0);
                }
                PowerAction::Lock => {
                    LockWorkStation();
                }
                PowerAction::Hibernate => {
                    SetSuspendState(1, 0, 0);
                }
                PowerAction::Restart => {
                    taskbar::restore_for_exit();
                    let _ = std::process::Command::new("C:\\Windows\\System32\\shutdown.exe")
                        .args(["/r", "/t", "0"])
                        .creation_flags(0x0800_0000)
                        .spawn();
                }
                PowerAction::Shutdown => {
                    taskbar::restore_for_exit();
                    let _ = std::process::Command::new("C:\\Windows\\System32\\shutdown.exe")
                        .args(["/s", "/t", "0"])
                        .creation_flags(0x0800_0000)
                        .spawn();
                }
                PowerAction::Settings => {
                    apps::launch_path("ms-settings:powersleep");
                }
                PowerAction::None => {}
            }
            return 0;
        }

        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn control_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_SPEED_UPDATE => {
            let gen = wparam;
            with_app(|app| {
                if gen == app.speed_gen {
                    if let Some(ref h) = app.speed_handle {
                        app.speed_snapshot = h.snapshot();
                        if matches!(app.speed_snapshot.phase, SpeedPhase::Done | SpeedPhase::Error) {
                            app.speed_handle = None;
                        }
                    }
                    if app.control_open && app.control_page == ControlPage::SpeedTest {
                        app.redraw_control(None);
                    }
                }
            });
            return 0;
        }

        WM_CTRL_REFRESH => {
            let token = wparam;
            with_app(|app| {
                if (token & CTRL_OP_BT_MASK) != 0 {
                    let gen = token & !CTRL_OP_BT_MASK;
                    if gen == app.bt_op_gen {
                        app.bt_op_busy = false;
                        if lparam == 0 {
                            app.control_status = "Connection timed out — try again".to_string();
                        } else {
                            app.control_status.clear();
                        }
                    }
                } else if (token & CTRL_OP_WIFI_MASK) != 0 {
                    let gen = token & !CTRL_OP_WIFI_MASK;
                    if gen == app.wifi_op_gen {
                        app.wifi_op_busy = false;
                        if lparam == 0 {
                            app.control_status = "Could not connect — check password or signal".to_string();
                        } else {
                            app.control_status.clear();
                        }
                    }
                } else if !app.bt_op_busy && !app.wifi_op_busy {
                    app.control_status.clear();
                }
                if app.control_open {
                    app.refresh_control_wireless(false);
                    app.redraw_control(None);
                    app.redraw_dock();
                } else {
                    // Popup closed while background Wi-Fi/BT connect or disconnect finished:
                    // still update dock mini-icon connected colors immediately!
                    app.refresh_control_wireless(false);
                    if !app.is_fully_hidden() {
                        app.redraw_dock();
                    }
                }
            });
            return 0;
        }

        WM_ACTIVATE => {
            let state = (wparam as u32) & 0xFFFF;
            if state == WA_INACTIVE {
                with_app(|app| {
                    if !app.menu_open
                        && !app.should_ignore_spurious_deactivate(hwnd, lparam as HWND)
                    {
                        app.close_control();
                    }
                });
            }
            return 0;
        }

        WM_KEYDOWN => {
            let vk = wparam as u16;
            with_app(|app| match vk {
                VK_ESCAPE => {
                    if app.wifi_pw_ssid.is_some() {
                        app.wifi_pw_ssid = None;
                        app.wifi_pw_text.clear();
                        app.redraw_control(None);
                    } else if app.control_page == ControlPage::SpeedTest {
                        app.stop_speed_test();
                        app.control_page = app.speed_return_page;
                        app.control_hover = ControlHit::None;
                        app.reposition_and_redraw_control();
                    } else if app.control_page != ControlPage::Main {
                        app.control_page = ControlPage::Main;
                        app.control_hover = ControlHit::None;
                        app.control_status.clear();
                        app.reposition_and_redraw_control();
                    } else {
                        app.close_control();
                    }
                }
                VK_RETURN => {
                    if app.control_page == ControlPage::Wifi && app.wifi_pw_ssid.is_some() {
                        app.submit_wifi_password();
                    }
                }
                VK_BACK => {
                    if app.control_page == ControlPage::Wifi && app.wifi_pw_ssid.is_some() {
                        app.wifi_pw_text.pop();
                        app.redraw_control(None);
                    }
                }
                0x56 /* 'V' */ => {
                    if app.control_page == ControlPage::Wifi
                        && app.wifi_pw_ssid.is_some()
                        && (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0
                    {
                        if let Some(clip) = read_clipboard_text(hwnd) {
                            for c in clip.chars() {
                                if app.wifi_pw_text.chars().count() >= 64 {
                                    break;
                                }
                                if !c.is_control() {
                                    app.wifi_pw_text.push(c);
                                }
                            }
                            app.redraw_control(None);
                        }
                    }
                }
                _ => {}
            });
            return 0;
        }

        WM_CHAR => {
            let ch = wparam as u32;
            if (0x20..0x7F).contains(&ch) {
                if let Some(c) = char::from_u32(ch) {
                    with_app(|app| {
                        if app.control_page == ControlPage::Wifi
                            && app.wifi_pw_ssid.is_some()
                            && app.wifi_pw_text.len() < 64
                        {
                            app.wifi_pw_text.push(c);
                            app.redraw_control(None);
                        }
                    });
                }
            }
            return 0;
        }

        WM_LBUTTONDOWN => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            let start_vol = with_app(|app| {
                let hit = control_popup_hit_test(
                    x,
                    y,
                    app.control_page,
                    app.control_expanded,
                    app.media.has_session,
                    app.control_sub_radio_on(),
                    app.control_sub_item_count(),
                    app.control_sub_scroll,
                    app.wifi_pw_ssid.is_some(),
                    app.audio_mixer.outputs.len(),
                    app.audio_mixer.apps.len(),
                );
                if hit == ControlHit::VolSlider {
                    app.volume_dragging = true;
                    app.control_hover = ControlHit::VolSlider;
                    let target =
                        control_volume_pct_from_x(x, app.control_expanded, app.media.has_session);
                    if let Some((vol, muted)) = app.telemetry.set_volume(target) {
                        app.sys.volume_pct = vol;
                        app.sys.muted = muted;
                        app.redraw_control(None);
                        app.redraw_dock();
                    }
                    true
                } else if let ControlHit::AudioAppSlider(idx) = hit {
                    if let Some(a) = app.audio_mixer.apps.get_mut(idx) {
                        let target = audio_app_pct_from_x(x);
                        let pid = a.pid;
                        if audio_mixer::set_app_audio(pid, Some(target), Some(false)) {
                            a.volume_pct = target;
                            a.muted = false;
                            app.audio_drag_app_idx = Some(idx);
                            app.control_hover = ControlHit::AudioAppSlider(idx);
                            app.redraw_control(None);
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                } else {
                    false
                }
            })
            .unwrap_or(false);
            if start_vol {
                SetCapture(hwnd);
            }
            return 0;
        }

        WM_CAPTURECHANGED => {
            with_app(|app| {
                app.volume_dragging = false;
                app.audio_drag_app_idx = None;
            });
            return 0;
        }

        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as u16 as i16) as i32;
            with_app(|app| {
                if app.control_page == ControlPage::Main {
                    let step = if delta > 0 { 4 } else { -4 };
                    if let Some((vol, muted)) = app.telemetry.adjust_volume(step) {
                        app.sys.volume_pct = vol;
                        app.sys.muted = muted;
                        app.redraw_control(None);
                        app.redraw_dock();
                    }
                } else if app.control_page == ControlPage::Audio {
                    if let ControlHit::AudioAppSlider(idx) | ControlHit::AudioAppMute(idx) =
                        app.control_hover
                    {
                        if let Some(a) = app.audio_mixer.apps.get_mut(idx) {
                            let step: i32 = if delta > 0 { 5 } else { -5 };
                            let next = (a.volume_pct as i32 + step).clamp(0, 100) as u32;
                            if audio_mixer::set_app_audio(a.pid, Some(next), Some(false)) {
                                a.volume_pct = next;
                                a.muted = false;
                                app.redraw_control(None);
                            }
                        }
                    }
                } else if app.wifi_pw_ssid.is_none() {
                    let max_sc = app.control_sub_item_count().saturating_sub(CTRL_SUB_MAX_ROWS);
                    let next = if delta > 0 {
                        app.control_sub_scroll.saturating_sub(1)
                    } else {
                        (app.control_sub_scroll + 1).min(max_sc)
                    };
                    if next != app.control_sub_scroll {
                        app.control_sub_scroll = next;
                        app.redraw_control(None);
                    }
                }
            });
            return 0;
        }

        WM_MOUSEMOVE => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            with_app(|app| {
                if !app.tracking_control_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    app.tracking_control_mouse = true;
                }
                if app.volume_dragging {
                    let target =
                        control_volume_pct_from_x(x, app.control_expanded, app.media.has_session);
                    if app.sys.volume_pct != target || app.sys.muted {
                        if let Some((vol, muted)) = app.telemetry.set_volume(target) {
                            app.sys.volume_pct = vol;
                            app.sys.muted = muted;
                            app.redraw_control(None);
                            app.redraw_dock();
                        }
                    }
                    return;
                }
                if let Some(idx) = app.audio_drag_app_idx {
                    let target = audio_app_pct_from_x(x);
                    if let Some(a) = app.audio_mixer.apps.get_mut(idx) {
                        if a.volume_pct != target || a.muted {
                            if audio_mixer::set_app_audio(a.pid, Some(target), Some(false)) {
                                a.volume_pct = target;
                                a.muted = false;
                                app.redraw_control(None);
                            }
                        }
                    }
                    return;
                }
                let h = control_popup_hit_test(
                    x,
                    y,
                    app.control_page,
                    app.control_expanded,
                    app.media.has_session,
                    app.control_sub_radio_on(),
                    app.control_sub_item_count(),
                    app.control_sub_scroll,
                    app.wifi_pw_ssid.is_some(),
                    app.audio_mixer.outputs.len(),
                    app.audio_mixer.apps.len(),
                );
                if h != app.control_hover {
                    app.control_hover = h;
                    app.redraw_control(None);
                }
            });
            return 0;
        }

        WM_MOUSELEAVE => {
            with_app(|app| {
                app.tracking_control_mouse = false;
                if !app.volume_dragging && app.control_hover != ControlHit::None {
                    app.control_hover = ControlHit::None;
                    if app.control_open {
                        app.redraw_control(None);
                    }
                }
            });
            return 0;
        }

        WM_SETCURSOR => {
            let interactive = with_app_ref(|app| {
                app.volume_dragging || app.control_hover != ControlHit::None
            })
            .unwrap_or(false);
            let cur = LoadCursorW(null_mut(), if interactive { IDC_HAND } else { IDC_ARROW });
            SetCursor(cur);
            return 1;
        }

        WM_LBUTTONUP => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            let was_vol = with_app(|app| {
                if app.volume_dragging || app.audio_drag_app_idx.is_some() {
                    app.volume_dragging = false;
                    app.audio_drag_app_idx = None;
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
            if was_vol {
                ReleaseCapture();
                return 0;
            }

            enum CtrlAction {
                None,
                Uri(&'static str),
                Cast,
                Project,
                LiveCaptions,
            }

            let act = with_app(|app| {
                let hit = control_popup_hit_test(
                    x,
                    y,
                    app.control_page,
                    app.control_expanded,
                    app.media.has_session,
                    app.control_sub_radio_on(),
                    app.control_sub_item_count(),
                    app.control_sub_scroll,
                    app.wifi_pw_ssid.is_some(),
                    app.audio_mixer.outputs.len(),
                    app.audio_mixer.apps.len(),
                );
                match hit {
                    ControlHit::WifiToggle => {
                        let target = !app.sys.wifi_on;
                        app.spawn_radio_toggle(1, target);
                        CtrlAction::None
                    }
                    ControlHit::WifiSub => {
                        app.control_page = ControlPage::Wifi;
                        app.control_hover = ControlHit::None;
                        app.control_sub_scroll = 0;
                        app.wifi_networks.clear();
                        if !app.wifi_op_busy {
                            app.control_status.clear();
                        }
                        app.wifi_pw_ssid = None;
                        app.wifi_pw_text.clear();
                        app.refresh_control_wireless(true);
                        app.reposition_and_redraw_control();
                        if app.sys.wifi_on {
                            let hwnd_raw = app.control_hwnd as isize;
                            let _ = std::thread::Builder::new().name("lucent-wscan".into()).spawn(move || {
                                std::thread::sleep(std::time::Duration::from_millis(1600));
                                PostMessageW(hwnd_raw as HWND, WM_CTRL_REFRESH, 0, 0);
                            });
                        }
                        CtrlAction::None
                    }
                    ControlHit::BtToggle => {
                        let target = !app.sys.bt_on;
                        app.spawn_radio_toggle(3, target);
                        CtrlAction::None
                    }
                    ControlHit::BtSub => {
                        app.control_page = ControlPage::Bluetooth;
                        app.control_hover = ControlHit::None;
                        app.control_sub_scroll = 0;
                        app.bt_devices.clear();
                        if !app.bt_op_busy {
                            app.control_status.clear();
                        }
                        app.refresh_control_wireless(true);
                        app.reposition_and_redraw_control();
                        CtrlAction::None
                    }
                    ControlHit::SpeedTest => {
                        app.open_speed_test();
                        CtrlAction::None
                    }
                    ControlHit::SpeedAction => {
                        let running = matches!(
                            app.speed_snapshot.phase,
                            SpeedPhase::Latency | SpeedPhase::Download | SpeedPhase::Upload
                        );
                        if running {
                            app.stop_speed_test();
                            app.speed_snapshot.phase = SpeedPhase::Idle;
                            app.speed_snapshot.progress = 0.0;
                            app.redraw_control(None);
                        } else {
                            app.start_or_restart_speed_test();
                        }
                        CtrlAction::None
                    }
                    ControlHit::SubBack => {
                        if app.control_page == ControlPage::SpeedTest {
                            app.stop_speed_test();
                            app.control_page = app.speed_return_page;
                            app.control_hover = ControlHit::None;
                            if app.control_page == ControlPage::Wifi {
                                app.refresh_control_wireless(false);
                            }
                            app.reposition_and_redraw_control();
                        } else if app.wifi_pw_ssid.is_some() {
                            app.wifi_pw_ssid = None;
                            app.wifi_pw_text.clear();
                            app.redraw_control(None);
                        } else {
                            app.control_page = ControlPage::Main;
                            app.control_hover = ControlHit::None;
                            app.control_status.clear();
                            app.reposition_and_redraw_control();
                        }
                        CtrlAction::None
                    }
                    ControlHit::SubRefresh => {
                        app.control_status = "Scanning...".to_string();
                        app.redraw_control(None);
                        app.refresh_control_wireless(true);
                        app.redraw_control(None);
                        let hwnd_raw = app.control_hwnd as isize;
                        let delay = if app.control_page == ControlPage::Wifi { 1600 } else { 400 };
                        let _ = std::thread::Builder::new().name("lucent-wscan".into()).spawn(move || {
                            std::thread::sleep(std::time::Duration::from_millis(delay));
                            PostMessageW(hwnd_raw as HWND, WM_CTRL_REFRESH, 0, 0);
                        });
                        CtrlAction::None
                    }
                    ControlHit::SubToggle => {
                        match app.control_page {
                            ControlPage::Wifi => {
                                let target = !app.sys.wifi_on;
                                app.spawn_radio_toggle(1, target);
                            }
                            ControlPage::Bluetooth => {
                                let target = !app.sys.bt_on;
                                app.spawn_radio_toggle(3, target);
                            }
                            ControlPage::Main | ControlPage::SpeedTest | ControlPage::Audio => {}
                        }
                        CtrlAction::None
                    }
                    ControlHit::SubItem(idx) => {
                        match app.control_page {
                            ControlPage::Wifi => {
                                if let Some(net) = app.wifi_networks.get(idx).cloned() {
                                    if net.connected {
                                        app.start_wifi_disconnect(net.ssid);
                                    } else if net.has_profile || !net.secured {
                                        app.start_wifi_connect(
                                            net.ssid,
                                            net.profile_name,
                                            None,
                                            net.secured,
                                        );
                                    } else {
                                        // Unsaved secured Wi-Fi network -> show inline password prompt right inside popup!
                                        app.wifi_pw_ssid = Some(net.ssid);
                                        app.wifi_pw_text.clear();
                                        app.control_status.clear();
                                        app.control_hover = ControlHit::None;
                                        app.redraw_control(None);
                                    }
                                }
                            }
                            ControlPage::Bluetooth => {
                                if app.bt_op_busy {
                                    // Avoid colliding radio calls while a connect/disconnect is already in progress
                                    return CtrlAction::None;
                                }
                                if let Some(dev) = app.bt_devices.get(idx).cloned() {
                                    let connect = !dev.connected;
                                    let dev_addr = dev.address;
                                    app.bt_op_busy = true;
                                    app.bt_op_gen = (app.bt_op_gen.wrapping_add(1) & 0x0FFF_FFFF).max(1);
                                    let token = CTRL_OP_BT_MASK | app.bt_op_gen;
                                    app.control_status = if connect {
                                        format!("Connecting to {}...", dev.name)
                                    } else {
                                        format!("Disconnecting {}...", dev.name)
                                    };
                                    app.redraw_control(None);
                                    let hwnd_raw = app.control_hwnd as isize;
                                    let _ = std::thread::Builder::new().name("lucent-bt".into()).spawn(move || {
                                        let ok = sysinfo::set_bluetooth_audio_connected(dev_addr, connect);
                                        PostMessageW(
                                            hwnd_raw as HWND,
                                            WM_CTRL_REFRESH,
                                            token,
                                            if ok { 1 } else { 0 },
                                        );
                                    });
                                }
                            }
                            ControlPage::Main | ControlPage::SpeedTest | ControlPage::Audio => {}
                        }
                        CtrlAction::None
                    }
                    ControlHit::WifiPwConnect => {
                        app.submit_wifi_password();
                        CtrlAction::None
                    }
                    ControlHit::WifiPwCancel => {
                        app.wifi_pw_ssid = None;
                        app.wifi_pw_text.clear();
                        app.control_hover = ControlHit::None;
                        app.redraw_control(None);
                        CtrlAction::None
                    }
                    ControlHit::SubMoreSettings => {
                        let uri = match app.control_page {
                            ControlPage::Wifi => "ms-settings:network-wifi",
                            ControlPage::Audio => "ms-settings:apps-volume",
                            _ => "ms-settings:bluetooth",
                        };
                        app.close_control();
                        CtrlAction::Uri(uri)
                    }
                    ControlHit::More => {
                        app.control_expanded = !app.control_expanded;
                        app.control_hover = ControlHit::More;
                        app.reposition_and_redraw_control();
                        CtrlAction::None
                    }
                    ControlHit::VolMute => {
                        if let Some((vol, muted)) = app.telemetry.toggle_mute() {
                            app.sys.volume_pct = vol;
                            app.sys.muted = muted;
                            app.redraw_control(None);
                            app.redraw_dock();
                        }
                        CtrlAction::None
                    }
                    ControlHit::VolSlider | ControlHit::None => CtrlAction::None,
                    ControlHit::Airplane => {
                        app.close_control();
                        CtrlAction::Uri("ms-settings:network-airplanemode")
                    }
                    ControlHit::Accessibility => {
                        app.close_control();
                        CtrlAction::Uri("ms-settings:easeofaccess")
                    }
                    ControlHit::LiveCaptions => {
                        app.close_control();
                        CtrlAction::LiveCaptions
                    }
                    ControlHit::Hotspot => {
                        app.close_control();
                        CtrlAction::Uri("ms-settings:network-mobilehotspot")
                    }
                    ControlHit::NearbyShare => {
                        app.close_control();
                        CtrlAction::Uri("ms-settings:crossdevice")
                    }
                    ControlHit::Cast => {
                        app.close_control();
                        CtrlAction::Cast
                    }
                    ControlHit::Project => {
                        app.close_control();
                        CtrlAction::Project
                    }
                    ControlHit::MediaPrev => {
                        app.trigger_media_action(MediaAction::Prev);
                        CtrlAction::None
                    }
                    ControlHit::MediaPlayPause => {
                        app.media.playing = !app.media.playing;
                        app.redraw_control(None);
                        app.trigger_media_action(MediaAction::TogglePlayPause);
                        CtrlAction::None
                    }
                    ControlHit::MediaNext => {
                        app.trigger_media_action(MediaAction::Next);
                        CtrlAction::None
                    }
                    ControlHit::VolMixer => {
                        app.control_page = ControlPage::Audio;
                        app.control_hover = ControlHit::None;
                        app.audio_mixer = audio_mixer::read_audio_mixer_snapshot();
                        app.reposition_and_redraw_control();
                        CtrlAction::None
                    }
                    ControlHit::AudioMicMute => {
                        if let Some(m) = audio_mixer::toggle_mic_mute() {
                            app.audio_mixer.mic_available = true;
                            app.audio_mixer.mic_muted = m;
                            app.redraw_control(None);
                        }
                        CtrlAction::None
                    }
                    ControlHit::AudioOutput(idx) => {
                        if let Some(dev) = app.audio_mixer.outputs.get(idx).cloned() {
                            if audio_mixer::set_default_output_device(&dev.id) {
                                app.audio_mixer = audio_mixer::read_audio_mixer_snapshot();
                                app.sys = app.telemetry.read_with_format(app.clock_fmt, false);
                                app.redraw_control(None);
                                app.redraw_dock();
                            }
                        }
                        CtrlAction::None
                    }
                    ControlHit::AudioAppMute(idx) => {
                        if let Some(a) = app.audio_mixer.apps.get_mut(idx) {
                            let next = !a.muted;
                            if audio_mixer::set_app_audio(a.pid, None, Some(next)) {
                                a.muted = next;
                                app.redraw_control(None);
                            }
                        }
                        CtrlAction::None
                    }
                    ControlHit::AudioAppSlider(_) => CtrlAction::None,
                    ControlHit::Settings => {
                        app.close_control();
                        CtrlAction::Uri("ms-settings:")
                    }
                }
            })
            .unwrap_or(CtrlAction::None);

            match act {
                CtrlAction::Uri(uri) => apps::launch_path(uri),
                CtrlAction::Cast => winkey::trigger_cast(),
                CtrlAction::Project => winkey::trigger_project(),
                CtrlAction::LiveCaptions => winkey::trigger_live_captions(),
                CtrlAction::None => {}
            }
            return 0;
        }

        WM_RBUTTONUP => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            let target_net = with_app_ref(|app| {
                if app.control_page != ControlPage::Wifi || app.wifi_pw_ssid.is_some() {
                    return None;
                }
                if let ControlHit::SubItem(idx) = control_popup_hit_test(
                    x,
                    y,
                    app.control_page,
                    app.control_expanded,
                    app.media.has_session,
                    app.control_sub_radio_on(),
                    app.control_sub_item_count(),
                    app.control_sub_scroll,
                    false,
                    0,
                    0,
                ) {
                    app.wifi_networks.get(idx).cloned()
                } else {
                    None
                }
            })
            .flatten();

            if let Some(net) = target_net {
                let menu = CreatePopupMenu();
                if !menu.is_null() {
                    let conn_txt = wide(if net.connected { "Disconnect" } else { "Connect" });
                    let props_txt = wide("Properties");
                    AppendMenuW(menu, MF_STRING, CMD_WIFI_CONN, conn_txt.as_ptr());
                    AppendMenuW(menu, MF_STRING, CMD_WIFI_PROPS, props_txt.as_ptr());
                    if net.has_profile {
                        AppendMenuW(menu, MF_SEPARATOR, 0, null());
                        let forget_txt = wide("Forget");
                        AppendMenuW(menu, MF_STRING, CMD_WIFI_FORGET, forget_txt.as_ptr());
                    }
                    let mut pt: POINT = std::mem::zeroed();
                    GetCursorPos(&mut pt);
                    SetForegroundWindow(hwnd);
                    with_app(|app| app.menu_open = true);
                    let cmd = TrackPopupMenu(
                        menu,
                        TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN | TPM_RETURNCMD,
                        pt.x,
                        pt.y,
                        0,
                        hwnd,
                        null(),
                    ) as usize;
                    DestroyMenu(menu);
                    with_app(|app| {
                        app.menu_open = false;
                        app.last_dock_active = Instant::now();
                    });

                    if cmd == CMD_WIFI_CONN {
                        with_app(|app| {
                            if net.connected {
                                app.start_wifi_disconnect(net.ssid.clone());
                            } else if net.has_profile || !net.secured {
                                app.start_wifi_connect(
                                    net.ssid.clone(),
                                    net.profile_name.clone(),
                                    None,
                                    net.secured,
                                );
                            } else {
                                app.wifi_pw_ssid = Some(net.ssid.clone());
                                app.wifi_pw_text.clear();
                                app.control_status.clear();
                                app.redraw_control(None);
                            }
                        });
                    } else if cmd == CMD_WIFI_PROPS {
                        with_app(|app| app.close_control());
                        apps::launch_path("ms-settings:network-wifi");
                    } else if cmd == CMD_WIFI_FORGET {
                        with_app(|app| {
                            app.start_wifi_forget(net.ssid.clone(), net.profile_name.clone());
                        });
                    } else if GetForegroundWindow() != hwnd {
                        with_app(|app| app.close_control());
                    }
                }
            }
            return 0;
        }

        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            let state = (wparam as u32) & 0xFFFF;
            if state == WA_INACTIVE {
                with_app(|app| {
                    if !app.menu_open
                        && !app.should_ignore_spurious_deactivate(hwnd, lparam as HWND)
                    {
                        app.close_tray();
                    }
                });
            }
            return 0;
        }

        WM_KEYDOWN => {
            if wparam as u16 == VK_ESCAPE {
                with_app(|app| app.close_tray());
            }
            return 0;
        }

        WM_MOUSEMOVE => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            with_app(|app| {
                if !app.tracking_tray_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    app.tracking_tray_mouse = true;
                }
                let h = tray_popup_hit_test(
                    x,
                    y,
                    app.tray_entries.len(),
                    &app.tray_drives,
                    app.tray_drives_expanded,
                );
                if h != app.tray_hover {
                    app.tray_hover = h;
                    app.redraw_tray(None);
                }
            });
            return 0;
        }

        WM_MOUSELEAVE => {
            with_app(|app| {
                app.tracking_tray_mouse = false;
                if app.tray_hover != TrayHit::None {
                    app.tray_hover = TrayHit::None;
                    if app.tray_open {
                        app.redraw_tray(None);
                    }
                }
            });
            return 0;
        }

        WM_SETCURSOR => {
            let interactive =
                with_app_ref(|app| app.tray_hover != TrayHit::None).unwrap_or(false);
            let cur = LoadCursorW(null_mut(), if interactive { IDC_HAND } else { IDC_ARROW });
            SetCursor(cur);
            return 1;
        }

        WM_LBUTTONUP => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            enum TrayClick {
                App(TrayEntry),
                Drive(String),
                None,
            }
            let action = with_app(|app| {
                let hit = tray_popup_hit_test(
                    x,
                    y,
                    app.tray_entries.len(),
                    &app.tray_drives,
                    app.tray_drives_expanded,
                );
                match hit {
                    TrayHit::DrivesMoreToggle => {
                        app.tray_drives_expanded = !app.tray_drives_expanded;
                        app.save_settings();
                        app.tray_hover = TrayHit::None;
                        app.reposition_tray_now();
                        TrayClick::None
                    }
                    TrayHit::Drive(i) => {
                        let root = app.tray_drives.get(i).map(|d| d.root.clone());
                        app.close_tray();
                        root.map(TrayClick::Drive).unwrap_or(TrayClick::None)
                    }
                    TrayHit::App(idx) => {
                        let entry = app.tray_entries.get(idx).cloned();
                        app.close_tray();
                        entry.map(TrayClick::App).unwrap_or(TrayClick::None)
                    }
                    TrayHit::None => TrayClick::None,
                }
            })
            .unwrap_or(TrayClick::None);
            match action {
                TrayClick::App(entry) => apps::activate_tray_entry(&entry),
                TrayClick::Drive(root) => apps::launch_path(&root),
                TrayClick::None => {}
            }
            return 0;
        }

        WM_RBUTTONUP => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            let entry = with_app_ref(|app| {
                if let TrayHit::App(idx) = tray_popup_hit_test(
                    x,
                    y,
                    app.tray_entries.len(),
                    &app.tray_drives,
                    app.tray_drives_expanded,
                ) {
                    app.tray_entries.get(idx).cloned()
                } else {
                    None
                }
            })
            .flatten();
            if let Some(e) = entry {
                let pin_path = apps::packaged_pin_target(&e.exe_path).unwrap_or_else(|| e.exe_path.clone());
                let already_pinned = with_app_ref(|app| {
                    app.pinned.iter().any(|(_, p)| p.eq_ignore_ascii_case(&pin_path))
                })
                .unwrap_or(false);
                let menu = CreatePopupMenu();
                if !menu.is_null() {
                    let open_txt = wide(&format!("Open {}", e.name));
                    let pin_txt = wide(if already_pinned {
                        "Unpin from Dock"
                    } else {
                        "Pin to Dock"
                    });
                    let quit_txt = wide(&format!("Quit {}", e.name));
                    AppendMenuW(menu, MF_STRING, CMD_TRAY_OPEN, open_txt.as_ptr());
                    AppendMenuW(menu, MF_STRING, CMD_TRAY_PIN, pin_txt.as_ptr());
                    AppendMenuW(menu, MF_SEPARATOR, 0, null());
                    AppendMenuW(menu, MF_STRING, CMD_TRAY_QUIT, quit_txt.as_ptr());
                    let mut pt: POINT = std::mem::zeroed();
                    GetCursorPos(&mut pt);
                    SetForegroundWindow(hwnd);
                    with_app(|app| app.menu_open = true);
                    let cmd = TrackPopupMenu(
                        menu,
                        TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN | TPM_RETURNCMD,
                        pt.x,
                        pt.y,
                        0,
                        hwnd,
                        null(),
                    ) as usize;
                    DestroyMenu(menu);
                    with_app(|app| {
                        app.menu_open = false;
                        app.last_dock_active = Instant::now();
                    });
                    if cmd == CMD_TRAY_OPEN {
                        with_app(|app| app.close_tray());
                        apps::activate_tray_entry(&e);
                    } else if cmd == CMD_TRAY_PIN {
                        with_app(|app| {
                            if already_pinned {
                                app.pinned.retain(|(_, p)| !p.eq_ignore_ascii_case(&pin_path));
                                apps::save_pinned(&app.pinned);
                                app.refresh_data();
                            } else {
                                app.pin_app_path(e.name.clone(), pin_path);
                            }
                            app.close_tray();
                        });
                    } else if cmd == CMD_TRAY_QUIT {
                        apps::quit_tray_entry(&e);
                        with_app(|app| app.close_tray());
                    } else if GetForegroundWindow() != hwnd {
                        with_app(|app| app.close_tray());
                    }
                }
            }
            return 0;
        }

        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn dock_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let tb_created = WM_TASKBARCREATED.load(Ordering::Relaxed);
    if tb_created != 0 && msg == tb_created {
        taskbar::on_taskbar_created();
        with_app(|app| {
            app.last_dock_rect = (0, 0, 0, 0);
            if !app.is_fully_hidden() {
                app.sync_dock_window(true);
            }
        });
        return 0;
    }

    match msg {
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,

        WM_QUERYENDSESSION | WM_ENDSESSION => {
            taskbar::restore_for_exit();
            return 1;
        }

        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            with_app(|app| app.handle_display_change());
            return 0;
        }

        WM_POWERBROADCAST => {
            taskbar::enforce_hidden();
            with_app(|app| app.on_power_broadcast());
            return 1;
        }

        WM_TOGGLE_LAUNCHER => {
            with_app(|app| app.toggle_launcher());
            return 0;
        }

        WM_EMERGENCY_RESTORE => {
            taskbar::apply(TaskbarMode::Native);
            return 0;
        }

        WM_MEASUREITEM_MSG => {
            let mis = lparam as *mut MeasureItemRaw;
            if !mis.is_null() && (*mis).item_id as usize == CMD_APP_CLOSE {
                let dpi_scale = render_scale().max(1.0);
                (*mis).item_width = (140.0 * dpi_scale).round() as u32;
                (*mis).item_height = (24.0 * dpi_scale).round() as u32;
                return 1;
            }
            return 0;
        }

        WM_DRAWITEM_MSG => {
            use windows_sys::Win32::Graphics::Gdi::{
                CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, FillRect, SelectObject,
                SetBkMode, SetTextColor, CLEARTYPE_QUALITY, DEFAULT_CHARSET, DEFAULT_PITCH,
                DT_LEFT, DT_SINGLELINE, DT_VCENTER, FF_SWISS, FW_NORMAL, OUT_DEFAULT_PRECIS,
                TRANSPARENT,
            };
            let dis = lparam as *const DrawItemRaw;
            if !dis.is_null() && (*dis).item_id as usize == CMD_APP_CLOSE {
                let hdc = (*dis).hdc;
                let rc = (*dis).rc_item;
                let selected = ((*dis).item_state & ODS_SELECTED_FLAG) != 0;
                // Soft pastel red-ish column (slightly richer coral on hover) — COLORREF is 0x00BBGGRR
                let bg_col: u32 = if selected { 0x00CE_CEFF } else { 0x00E8_E8FF };
                let brush = CreateSolidBrush(bg_col);
                if !brush.is_null() {
                    FillRect(hdc, &rc, brush);
                    DeleteObject(brush as _);
                }
                let dpi_scale = render_scale().max(1.0);
                let face = wide("Segoe UI");
                let font = CreateFontW(
                    -(12.0 * dpi_scale).round() as i32,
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
                let old_font = if !font.is_null() {
                    SelectObject(hdc, font as _)
                } else {
                    null_mut()
                };
                SetBkMode(hdc, TRANSPARENT as i32);
                SetTextColor(hdc, 0x0026_1CBA); // Crisp dark crimson text (RGB 186, 28, 38)
                let mut text_rc = rc;
                text_rc.left += (28.0 * dpi_scale).round() as i32;
                let label = wide("Close Window");
                DrawTextW(
                    hdc,
                    label.as_ptr(),
                    (label.len() - 1) as i32,
                    &mut text_rc,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                );
                if !old_font.is_null() {
                    SelectObject(hdc, old_font);
                }
                if !font.is_null() {
                    DeleteObject(font as _);
                }
                return 1;
            }
            return 0;
        }

        WM_COLOR_PICKED => {
            let packed = wparam as u32;
            let r = ((packed >> 16) & 0xFF) as u8;
            let g = ((packed >> 8) & 0xFF) as u8;
            let b = (packed & 0xFF) as u8;
            let hex = format!("#{r:02X}{g:02X}{b:02X}");
            write_clipboard_text(hwnd, &hex);
            with_app(|app| {
                app.show_osd(
                    OsdKind::AiQuota {
                        label: format!("Copied {hex} · rgb({r},{g},{b})"),
                        low: false,
                    },
                    2200,
                );
            });
            return 0;
        }

        WM_MEDIA_WATCH => {
            if let Some(snap) = media::take_watched_media() {
                with_app(|app| app.on_media_snapshot_updated(snap));
            }
            return 0;
        }

        WM_LYRICS_READY => {
            let gen = wparam;
            let ptr = lparam as *mut lyrics::TrackLyrics;
            let boxed = if !ptr.is_null() {
                Some(Box::from_raw(ptr))
            } else {
                None
            };
            with_app(|app| {
                if gen == app.media_lyrics_gen {
                    app.media_lyrics = boxed.map(|b| *b);
                    render::clear_media_glass_cache();
                    if app.media_pill_shown {
                        app.redraw_media_pill();
                    }
                }
            });
            return 0;
        }

        WM_MEDIA_BRIDGE => {
            let st = media_bridge::snapshot();
            with_app(|app| {
                let was_conn = app.media_bridge.connected;
                app.media_bridge = st;
                if app.media_bridge.connected && !was_conn {
                    media_bridge::queue_command(media_bridge::BridgeCmd::SetAutoPip(
                        app.media_auto_pip,
                    ));
                }
                if !app.media_speed_dragging && media_bridge::is_connected_fresh() {
                    app.media_speed_rate = app.media_bridge.playback_rate;
                }
                if app.media_pill_shown {
                    app.redraw_media_pill();
                }
            });
            return 0;
        }

        WM_MEDIA_READY => {
            let gen = wparam;
            if let Ok(g) = latest_media_slot().lock() {
                let snap = g.clone();
                with_app(|app| {
                    if gen == app.media_gen {
                        app.on_media_snapshot_updated(snap);
                    }
                });
            }
            return 0;
        }

        WM_OSD_HOTKEY => {
            if let Some((vk, lock_on)) = winkey::take_pending_osd() {
                with_app(|app| {
                    if vk == 0x14 {
                        app.show_osd(OsdKind::CapsLock { on: lock_on }, 1350);
                    } else if vk == 0x90 {
                        app.show_osd(OsdKind::NumLock { on: lock_on }, 1350);
                    } else {
                        let snap = app.telemetry.read_with_format(app.clock_fmt, false);
                        app.sys.volume_pct = snap.volume_pct;
                        app.sys.muted = snap.muted;
                        app.osd.last_vol = (snap.volume_pct, snap.muted);
                        app.show_osd(
                            OsdKind::Volume {
                                pct: snap.volume_pct,
                                muted: snap.muted,
                            },
                            1500,
                        );
                        if app.dock_shown {
                            app.redraw_dock();
                        }
                        if app.control_open {
                            app.redraw_control(None);
                        }
                    }
                });
            }
            return 0;
        }

        WM_SETCURSOR => {
            let interactive = with_app_ref(|app| !matches!(app.hover, DockHit::None | DockHit::PillBg))
                .unwrap_or(false);
            let cur = LoadCursorW(null_mut(), if interactive { IDC_HAND } else { IDC_ARROW });
            SetCursor(cur);
            return 1;
        }

        WM_LBUTTONDOWN => {
            let x = to_logical_f32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_f32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            let start_drag = with_app(|app| {
                if let DockHit::App(idx) = app.metrics.hit_test(x, y, app.show_pin_tab) {
                    app.drag = Some(DragState {
                        cur_idx: idx,
                        start_x: x,
                        active: false,
                    });
                    app.last_dock_active = Instant::now();
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
            if start_drag {
                SetCapture(hwnd);
            }
            return 0;
        }

        WM_CAPTURECHANGED => {
            with_app(|app| {
                if let Some(d) = app.drag.take() {
                    if d.active {
                        apps::save_pinned(&app.pinned);
                    }
                }
            });
            return 0;
        }

        WM_MOUSEMOVE => {
            let x = to_logical_f32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_f32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            with_app(|app| {
                // If auto-hide is actively sliding the dock away, ignore stray mouse moves over the retreating window
                if app.auto_hide_dock && app.dock_slide_target >= 0.5 {
                    return;
                }
                if !app.tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    app.tracking_mouse = true;
                }
                app.cursor_inside = true;
                app.cursor_x = x;
                app.last_dock_active = Instant::now();

                // Drag-to-reorder app icons (works with both click-hold-drag & touchpad double-tap-hold-drag!)
                if let Some(mut d) = app.drag {
                    if !d.active && (x - d.start_x).abs() > 6.0 {
                        d.active = true;
                        app.drag = Some(d);
                        app.close_winlist();
                        app.close_preview();
                    }
                    if d.active && !app.items.is_empty() {
                        let stride = render::SLOT_W + render::SLOT_GAP;
                        let rel = ((x - app.metrics.apps_start_x) / stride).floor() as isize;
                        let target = rel.clamp(0, (app.items.len() - 1) as isize) as usize;
                        if target != d.cur_idx {
                            app.move_dock_app(d.cur_idx, target);
                        } else {
                            app.hover = DockHit::App(d.cur_idx);
                        }
                        app.update_hover_targets();
                        return;
                    }
                }

                let prev_hover = app.hover;
                let h = app.metrics.hit_test(x, y, app.show_pin_tab);
                app.hover = h;
                // Auto-preview multi-window apps (220ms -> Window Picker) AND single-window running apps (550ms -> Live GPU Preview)!
                if !app.launcher_open
                    && !app.tray_open
                    && !app.power_open
                    && !app.control_open
                    && !app.calendar_open
                    && !app.ai_open
                    && !app.usage_open
                    && !app.menu_open
                {
                    if let DockHit::App(idx) = h {
                        let win_count = app
                            .items
                            .get(idx)
                            .map(|it| it.hwnds.len())
                            .unwrap_or(0);
                        if win_count >= 2 {
                            app.cancel_single_preview_hover();
                            if app.preview_from_dock {
                                app.close_preview();
                            }
                            let same_open = app.winlist_open
                                && app
                                    .items
                                    .get(idx)
                                    .map(|it| it.key == app.winlist_app_key)
                                    .unwrap_or(false);
                            if same_open {
                                app.winlist_last_hover = Instant::now();
                                app.cancel_winlist_hover();
                            } else if app.winlist_pending_idx != Some(idx) {
                                app.winlist_pending_idx = Some(idx);
                                SetTimer(hwnd, TIMER_WINLIST_HOVER, 220, None);
                            }
                        } else if win_count == 1 {
                            app.cancel_winlist_hover();
                            if app.winlist_open && app.winlist_by_hover {
                                app.close_winlist();
                            }
                            let h_win = app.items[idx].hwnds[0];
                            if app.preview_open && app.preview_from_dock {
                                if app.preview_target_hwnd != h_win {
                                    app.show_preview_for_dock_app(idx);
                                }
                            } else if app.single_preview_pending_idx != Some(idx) {
                                app.single_preview_pending_idx = Some(idx);
                                SetTimer(hwnd, TIMER_SINGLE_PREVIEW, 550, None);
                            }
                        } else {
                            app.cancel_winlist_hover();
                            app.cancel_single_preview_hover();
                            if app.preview_from_dock {
                                app.close_preview();
                            }
                        }
                    } else {
                        app.cancel_winlist_hover();
                        app.cancel_single_preview_hover();
                        if app.preview_from_dock {
                            app.close_preview();
                        }
                    }
                }
                app.update_hover_targets();
                if h != prev_hover {
                    // Instant zero-latency hover highlight & tooltip redraw for ALL buttons (^, >_, CPU/RAM, Battery, Volume, Clock, Start, Pin, Desktop)!
                    app.redraw_dock();
                }
            });
            return 0;
        }

        WM_MOUSELEAVE => {
            with_app(|app| {
                let had_hover = app.hover != DockHit::None;
                app.tracking_mouse = false;
                app.cursor_inside = false;
                app.hover = DockHit::None;
                app.cancel_winlist_hover();
                app.cancel_single_preview_hover();
                // Do NOT immediately close preview_from_dock on dock mouseleave so the user can move UP into the preview card!
                // check_auto_hide() closes it cleanly ~260ms after cursor leaves both preview card and bridge.
                app.update_hover_targets();
                if had_hover && app.dock_shown {
                    app.redraw_dock();
                }
            });
            return 0;
        }

        WM_LBUTTONUP => {
            let x = to_logical_f32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_f32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            let (had_drag, was_dragged) = with_app(|app| {
                if let Some(d) = app.drag.take() {
                    if d.active {
                        apps::save_pinned(&app.pinned);
                        app.redraw_dock();
                        return (true, true);
                    }
                    return (true, false);
                }
                (false, false)
            })
            .unwrap_or((false, false));
            if had_drag {
                ReleaseCapture();
            }
            if was_dragged {
                return 0;
            }
            enum PostClick {
                None,
                ActivateApp(DockItem),
                LaunchTaskMgr(bool),
                LaunchShell(&'static str, bool),
                Calendar,
                ShowDesktop,
            }
            let action = with_app(|app| {
                let hit = app.metrics.hit_test(x, y, app.show_pin_tab);
                if hit != DockHit::Volume {
                    app.cancel_vol_click();
                }
                if hit != DockHit::Battery {
                    app.cancel_bat_click();
                }
                if hit != DockHit::TermBtn {
                    app.cancel_term_click();
                }
                if hit != DockHit::SysStats {
                    app.cancel_stats_click();
                }
                if hit != DockHit::StartBtn {
                    app.cancel_start_click();
                }
                match hit {
                    DockHit::StartBtn => {
                        app.close_tray();
                        app.close_power();
                        app.close_control();
                        app.close_calendar();
                        app.close_ai();
                        app.close_usage();
                        app.close_winlist();
                        if app.start_click_pending {
                            // Double-click Win/Start button -> open centered System Health & Optimizer popup!
                            app.start_click_pending = false;
                            KillTimer(hwnd, TIMER_START_CLICK);
                            app.close_launcher();
                            app.toggle_optimizer();
                        } else {
                            // Wait 260ms to distinguish single-click (Start / Quick Search) vs double-click (Optimizer)
                            app.start_click_pending = true;
                            SetTimer(hwnd, TIMER_START_CLICK, 260, None);
                        }
                        PostClick::None
                    }
                    DockHit::App(idx) => {
                        app.close_launcher();
                        app.close_tray();
                        app.close_power();
                        app.close_control();
                        app.close_calendar();
                        app.close_ai();
                        app.close_usage();
                        app.close_optimizer();
                        app.cancel_winlist_hover();
                        app.cancel_single_preview_hover();
                        if app.preview_from_dock {
                            app.close_preview();
                        }
                        if let Some(item) = app.items.get(idx).cloned() {
                            if item.hwnds.len() >= 2 {
                                // Multi-window app (e.g. multiple RDP / Chrome / Explorer windows):
                                // open or toggle the Liquid-Glass Window Picker so you can pick any window!
                                let same_open = app.winlist_open && app.winlist_app_key == item.key;
                                if same_open && !app.winlist_by_hover {
                                    app.close_winlist();
                                } else if same_open && app.winlist_by_hover {
                                    // Promote hover-opened picker to click-pinned so it stays open cleanly
                                    app.winlist_by_hover = false;
                                    SetForegroundWindow(app.winlist_hwnd);
                                } else if app.last_winlist_close.elapsed().as_millis() > 200 {
                                    app.open_winlist(idx, false);
                                }
                                PostClick::None
                            } else {
                                app.close_winlist();
                                PostClick::ActivateApp(item)
                            }
                        } else {
                            PostClick::None
                        }
                    }
                    DockHit::TrayBtn => {
                        app.toggle_tray();
                        PostClick::None
                    }
                    DockHit::TermBtn => {
                        app.close_launcher();
                        app.close_tray();
                        app.close_power();
                        app.close_control();
                        app.close_calendar();
                        app.close_ai();
                        app.close_usage();
                        app.close_optimizer();
                        app.close_winlist();
                        if app.term_click_pending {
                            // Double-click on `>_` -> launch PowerShell as Administrator!
                            app.term_click_pending = false;
                            KillTimer(hwnd, TIMER_TERM_CLICK);
                            PostClick::LaunchShell("powershell.exe", true)
                        } else {
                            // Wait 260ms to distinguish single-click (PowerShell) vs double-click (PowerShell Admin)
                            app.term_click_pending = true;
                            SetTimer(hwnd, TIMER_TERM_CLICK, 260, None);
                            PostClick::None
                        }
                    }
                    DockHit::AiBtn => {
                        app.toggle_ai();
                        PostClick::None
                    }
                    DockHit::UsageBtn => {
                        app.toggle_usage();
                        PostClick::None
                    }
                    DockHit::Battery => {
                        if app.bat_click_pending {
                            // Double-click on Battery -> toggle Energy Saver ON/OFF immediately!
                            app.bat_click_pending = false;
                            KillTimer(hwnd, TIMER_BAT_CLICK);
                            let bat = app.sys.battery_pct.unwrap_or(100);
                            app.sys.energy_saver = sysinfo::toggle_energy_saver(
                                app.sys.energy_saver,
                                app.sys.charging,
                                bat,
                            );
                            app.redraw_dock();
                            if app.power_open {
                                app.redraw_power(None);
                            }
                            app.show_osd(OsdKind::EnergySaver { on: app.sys.energy_saver }, 1400);
                        } else {
                            // Wait 260ms to distinguish single-click (Battery & Power popup) vs double-click (Energy Saver)
                            app.bat_click_pending = true;
                            SetTimer(hwnd, TIMER_BAT_CLICK, 260, None);
                        }
                        PostClick::None
                    }
                    DockHit::Volume => {
                        if app.vol_click_pending {
                            // Double-click on Volume -> toggle Mute / Unmute cleanly!
                            app.vol_click_pending = false;
                            KillTimer(hwnd, TIMER_VOL_CLICK);
                            if let Some((vol, muted)) = app.telemetry.toggle_mute() {
                                app.sys.volume_pct = vol;
                                app.sys.muted = muted;
                                app.redraw_dock();
                                if app.control_open {
                                    app.redraw_control(None);
                                }
                                app.show_osd(OsdKind::Volume { pct: vol, muted }, 1400);
                            }
                        } else {
                            // Wait 260ms to distinguish single-click (Volume/Quick Settings) vs double-click (Mute)
                            app.vol_click_pending = true;
                            SetTimer(hwnd, TIMER_VOL_CLICK, 260, None);
                        }
                        PostClick::None
                    }
                    DockHit::SysStats => {
                        app.close_launcher();
                        app.close_tray();
                        app.close_power();
                        app.close_control();
                        app.close_calendar();
                        app.close_ai();
                        app.close_usage();
                        app.close_optimizer();
                        app.close_winlist();
                        if app.stats_click_pending {
                            // Double-click CPU/RAM -> open Task Manager directly on the Performance tab!
                            app.stats_click_pending = false;
                            KillTimer(hwnd, TIMER_STATS_CLICK);
                            PostClick::LaunchTaskMgr(true)
                        } else {
                            // Wait 260ms to distinguish single-click (Processes) vs double-click (Performance)
                            app.stats_click_pending = true;
                            SetTimer(hwnd, TIMER_STATS_CLICK, 260, None);
                            PostClick::None
                        }
                    }
                    DockHit::Clock => {
                        app.close_launcher();
                        app.close_tray();
                        app.close_power();
                        app.close_control();
                        app.close_ai();
                        app.close_usage();
                        app.close_optimizer();
                        app.close_winlist();
                        if app.custom_calendar {
                            app.toggle_calendar();
                            PostClick::None
                        } else {
                            PostClick::Calendar
                        }
                    }
                    DockHit::PinDock => {
                        app.close_launcher();
                        app.close_tray();
                        app.close_power();
                        app.close_control();
                        app.close_calendar();
                        app.close_ai();
                        app.close_usage();
                        app.close_optimizer();
                        app.close_winlist();
                        app.auto_hide_dock = !app.auto_hide_dock;
                        app.save_settings();
                        app.last_dock_active = Instant::now();
                        app.sync_peek_timer();
                        if !app.auto_hide_dock {
                            app.dock_slide_target = 0.0;
                            app.hide_corner_clock_now();
                            app.start_anim();
                        }
                        app.redraw_dock();
                        PostClick::None
                    }
                    DockHit::ShowDesktop => {
                        app.close_launcher();
                        app.close_tray();
                        app.close_power();
                        app.close_control();
                        app.close_calendar();
                        app.close_ai();
                        app.close_usage();
                        app.close_optimizer();
                        app.close_winlist();
                        PostClick::ShowDesktop
                    }
                    DockHit::PillBg | DockHit::None => {
                        app.close_launcher();
                        app.close_tray();
                        app.close_power();
                        app.close_control();
                        app.close_calendar();
                        app.close_ai();
                        app.close_usage();
                        app.close_optimizer();
                        app.close_winlist();
                        PostClick::None
                    }
                }
            })
            .unwrap_or(PostClick::None);

            match action {
                PostClick::ActivateApp(item) => apps::activate_or_launch(&item),
                PostClick::LaunchTaskMgr(perf) => apps::launch_task_manager(perf),
                PostClick::LaunchShell(exe, admin) => apps::launch_shell(exe, admin),
                PostClick::Calendar => winkey::trigger_calendar(),
                PostClick::ShowDesktop => winkey::trigger_show_desktop(),
                PostClick::None => {}
            }
            return 0;
        }

        WM_DROPFILES => {
            let hdrop = wparam as HDROP;
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, null_mut(), 0);
            let mut dropped_items: Vec<(String, String)> = Vec::new();
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, null_mut(), 0);
                if len > 0 {
                    let mut buf = vec![0u16; (len + 1) as usize];
                    DragQueryFileW(hdrop, i, buf.as_mut_ptr(), len + 1);
                    let path = String::from_utf16_lossy(&buf[..len as usize]);
                    if let Some(resolved) = apps::resolve_dropped_app(&path) {
                        dropped_items.push(resolved);
                    }
                }
            }
            DragFinish(hdrop);
            if !dropped_items.is_empty() {
                with_app(|app| {
                    for (label, path) in dropped_items {
                        app.pin_app_path(label, path);
                    }
                });
            }
            return 0;
        }

        WM_RBUTTONUP => {
            let x = to_logical_f32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_f32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            // Check if user right-clicked the Quick Terminal (`>_`) button -> dedicated Shell picker menu!
            let is_term = with_app(|app| {
                app.cancel_vol_click();
                app.cancel_bat_click();
                app.cancel_term_click();
                app.cancel_stats_click();
                app.cancel_start_click();
                app.close_launcher();
                app.close_tray();
                app.close_power();
                app.close_control();
                app.close_calendar();
                app.close_ai();
                app.close_usage();
                app.close_optimizer();
                app.close_winlist();
                app.cancel_winlist_hover();
                app.metrics.hit_test(x, y, app.show_pin_tab) == DockHit::TermBtn
            })
            .unwrap_or(false);

            if is_term {
                let menu = CreatePopupMenu();
                if !menu.is_null() {
                    let s_cmd = wide("Command Prompt");
                    let s_cmd_a = wide("Command Prompt (Admin)");
                    let s_ps = wide("PowerShell");
                    let s_ps_a = wide("PowerShell (Admin)");
                    AppendMenuW(menu, MF_STRING, CMD_TERM_CMD, s_cmd.as_ptr());
                    AppendMenuW(menu, MF_STRING, CMD_TERM_CMD_ADMIN, s_cmd_a.as_ptr());
                    AppendMenuW(menu, MF_SEPARATOR, 0, null());
                    AppendMenuW(menu, MF_STRING, CMD_TERM_PS, s_ps.as_ptr());
                    AppendMenuW(menu, MF_STRING, CMD_TERM_PS_ADMIN, s_ps_a.as_ptr());
                    let mut pt: POINT = std::mem::zeroed();
                    GetCursorPos(&mut pt);
                    SetForegroundWindow(hwnd);
                    with_app(|app| app.menu_open = true);
                    let cmd = TrackPopupMenu(
                        menu,
                        TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN | TPM_RETURNCMD,
                        pt.x,
                        pt.y,
                        0,
                        hwnd,
                        null(),
                    ) as usize;
                    DestroyMenu(menu);
                    with_app(|app| {
                        app.menu_open = false;
                        app.last_dock_active = Instant::now();
                    });
                    match cmd {
                        CMD_TERM_CMD => apps::launch_shell("cmd.exe", false),
                        CMD_TERM_CMD_ADMIN => apps::launch_shell("cmd.exe", true),
                        CMD_TERM_PS => apps::launch_shell("powershell.exe", false),
                        CMD_TERM_PS_ADMIN => apps::launch_shell("powershell.exe", true),
                        _ => {}
                    }
                }
                return 0;
            }

            // Build standard dock menu inside a short borrow, then drop borrow BEFORE modal TrackPopupMenu!
            let menu = with_app(|app| {
                app.menu_open = true;
                let app_idx = match app.metrics.hit_test(x, y, app.show_pin_tab) {
                    DockHit::App(i) => Some(i),
                    _ => None,
                };
                app.build_dock_menu(app_idx)
            })
            .unwrap_or(null_mut());
            if !menu.is_null() {
                let mut pt: POINT = std::mem::zeroed();
                GetCursorPos(&mut pt);
                SetForegroundWindow(hwnd);
                let cmd = TrackPopupMenu(
                    menu,
                    TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN | TPM_RETURNCMD,
                    pt.x,
                    pt.y,
                    0,
                    hwnd,
                    null(),
                ) as usize;
                DestroyMenu(menu);
                let post = with_app(|app| {
                    app.menu_open = false;
                    app.last_dock_active = Instant::now();
                    if cmd != 0 {
                        app.handle_menu_cmd(cmd)
                    } else {
                        MenuPostAction::None
                    }
                })
                .unwrap_or(MenuPostAction::None);

                // Execute re-entrant / external actions OUTSIDE `with_app` so WM_DESTROY / ShellExecuteW
                // never contend with APP's RefCell borrow!
                match post {
                    MenuPostAction::Launch(path) => apps::launch_path(&path),
                    MenuPostAction::SetTaskbar(mode) => taskbar::apply(mode),
                    MenuPostAction::ToggleAutostart => {
                        if autostart::is_enabled() {
                            let _ = autostart::disable();
                        } else {
                            let _ = autostart::enable();
                        }
                    }
                    MenuPostAction::Exit(dock_h) => {
                        DestroyWindow(dock_h);
                    }
                    MenuPostAction::None => {}
                }
            } else {
                with_app(|app| app.menu_open = false);
            }
            return 0;
        }

        WM_TIMER => {
            if wparam == TIMER_ANIM {
                if let Some(target) = with_app(|app| app.step_anim()).flatten() {
                    apps::bring_window_for_drop(target);
                }
            } else if wparam == TIMER_POLL {
                with_app(|app| app.refresh_data());
            } else if wparam == TIMER_PEEK {
                with_app(|app| {
                    if app.peek_timer_ms <= 100 {
                        app.check_auto_hide();
                        app.media_fg_ticks = app.media_fg_ticks.wrapping_add(1);
                        if app.media_fg_ticks % 4 == 0
                            && app.floating_media_pill
                            && (app.media.playing || app.media_pill_shown)
                        {
                            app.sync_media_pill_visibility();
                        }
                    } else if app.floating_media_pill && (app.media.playing || app.media_pill_shown)
                    {
                        app.sync_media_pill_visibility();
                    }
                });
            } else if wparam == TIMER_OSD_HIDE {
                KillTimer(hwnd, TIMER_OSD_HIDE);
                with_app(|app| {
                    if app.osd.active {
                        app.start_anim();
                    }
                });
            } else if wparam == TIMER_VOL_CLICK {
                KillTimer(hwnd, TIMER_VOL_CLICK);
                with_app(|app| {
                    if app.vol_click_pending {
                        app.vol_click_pending = false;
                        app.toggle_control();
                    }
                });
            } else if wparam == TIMER_BAT_CLICK {
                KillTimer(hwnd, TIMER_BAT_CLICK);
                with_app(|app| {
                    if app.bat_click_pending {
                        app.bat_click_pending = false;
                        app.toggle_power();
                    }
                });
            } else if wparam == TIMER_TERM_CLICK {
                KillTimer(hwnd, TIMER_TERM_CLICK);
                let fire = with_app(|app| {
                    if app.term_click_pending {
                        app.term_click_pending = false;
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
                if fire {
                    apps::launch_shell("powershell.exe", false);
                }
            } else if wparam == TIMER_STATS_CLICK {
                KillTimer(hwnd, TIMER_STATS_CLICK);
                let fire = with_app(|app| {
                    if app.stats_click_pending {
                        app.stats_click_pending = false;
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
                if fire {
                    apps::launch_task_manager(false);
                }
            } else if wparam == TIMER_START_CLICK {
                KillTimer(hwnd, TIMER_START_CLICK);
                let fire_native = with_app(|app| {
                    if app.start_click_pending {
                        app.start_click_pending = false;
                        app.close_optimizer();
                        if winkey::is_winkey_enabled() {
                            app.toggle_launcher();
                            false
                        } else {
                            true
                        }
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
                if fire_native {
                    winkey::trigger_start_menu();
                }
            } else if wparam == TIMER_WINLIST_HOVER {
                KillTimer(hwnd, TIMER_WINLIST_HOVER);
                with_app(|app| {
                    if let Some(idx) = app.winlist_pending_idx.take() {
                        if app.hover == DockHit::App(idx)
                            && app.drag.is_none()
                            && !app.launcher_open
                            && !app.tray_open
                            && !app.power_open
                            && !app.control_open
                            && !app.calendar_open
                            && !app.ai_open
                            && !app.usage_open
                            && !app.menu_open
                        {
                            app.open_winlist(idx, true);
                        }
                    }
                });
            } else if wparam == TIMER_PREVIEW_HOVER {
                KillTimer(hwnd, TIMER_PREVIEW_HOVER);
                with_app(|app| {
                    if let Some(row_idx) = app.preview_pending_row.take() {
                        if app.winlist_open
                            && matches!(
                                app.winlist_hover,
                                WinListHit::Row(i) | WinListHit::CloseRow(i) if i == row_idx
                            )
                        {
                            app.show_preview_for_row(row_idx);
                        }
                    }
                });
            } else if wparam == TIMER_SINGLE_PREVIEW {
                KillTimer(hwnd, TIMER_SINGLE_PREVIEW);
                with_app(|app| {
                    if let Some(idx) = app.single_preview_pending_idx.take() {
                        if app.hover == DockHit::App(idx)
                            && app.drag.is_none()
                            && !app.launcher_open
                            && !app.tray_open
                            && !app.power_open
                            && !app.control_open
                            && !app.calendar_open
                            && !app.ai_open
                            && !app.usage_open
                            && !app.winlist_open
                            && !app.menu_open
                        {
                            app.show_preview_for_dock_app(idx);
                        }
                    }
                });
            } else if wparam == TIMER_MEDIA_EQ {
                with_app(|app| {
                    if app.media_pill_shown && app.media.playing {
                        app.media_eq_phase =
                            (app.media_eq_phase + 0.72) % (std::f32::consts::TAU * 20.0);
                        app.redraw_media_pill();
                    } else {
                        KillTimer(hwnd, TIMER_MEDIA_EQ);
                    }
                });
            } else if wparam == TIMER_MEDIA_DISMISS {
                with_app(|app| {
                    if app.media_drawer == MediaDrawerMode::Closed || !app.media_pill_shown {
                        KillTimer(hwnd, TIMER_MEDIA_DISMISS);
                        return;
                    }
                    if GetAsyncKeyState(VK_ESCAPE as i32) < 0 {
                        app.set_media_drawer(MediaDrawerMode::Closed);
                        return;
                    }
                    let btn_down = GetAsyncKeyState(VK_LBUTTON as i32) < 0
                        || GetAsyncKeyState(VK_RBUTTON as i32) < 0;
                    if btn_down
                        && !app.media_drawer_mouse_was_down
                        && !app.media_speed_dragging
                        && app.media_seek_drag_ms.is_none()
                    {
                        let mut pt: POINT = std::mem::zeroed();
                        let mut wr: RECT = std::mem::zeroed();
                        let inside = if GetCursorPos(&mut pt) != 0
                            && GetWindowRect(app.media_hwnd, &mut wr) != 0
                        {
                            let lx = to_logical_f32(pt.x - wr.left);
                            let ly = to_logical_f32(pt.y - wr.top);
                            let has_sub = app.current_media_subtitle().0.is_some();
                            let r = media_pill_active_rect(
                                app.media_expand_spring.pos,
                                app.media_drawer,
                                has_sub,
                                app.media_dock_edge,
                            );
                            lx >= r[0] && lx <= r[0] + r[2] && ly >= r[1] && ly <= r[1] + r[3]
                        } else {
                            false
                        };
                        if !inside {
                            app.media_pill_hovered = false;
                            app.media_pill_hover = MediaPillHit::None;
                            app.set_media_drawer(MediaDrawerMode::Closed);
                            return;
                        }
                    }
                    app.media_drawer_mouse_was_down = btn_down;
                });
            }
            return 0;
        }

        WM_DESTROY => {
            with_app(|app| app.cleanup());
            PostQuitMessage(0);
            return 0;
        }

        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn launcher_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            let state = (wparam as u32) & 0xFFFF;
            if state == WA_INACTIVE {
                with_app(|app| {
                    if !app.should_ignore_spurious_deactivate(hwnd, lparam as HWND) {
                        app.close_launcher();
                    }
                });
            }
            return 0;
        }

        WM_KEYDOWN => {
            let vk = wparam as u16;
            let launch_target = with_app(|app| match vk {
                VK_ESCAPE | VK_LWIN | VK_RWIN => {
                    app.close_launcher();
                    None
                }
                VK_BACK => {
                    if app.search_query.pop().is_some() {
                        app.search_selected = 0;
                        app.redraw_launcher(None);
                    }
                    None
                }
                VK_UP => {
                    if app.search_selected > 0 {
                        app.search_selected -= 1;
                        app.redraw_launcher(None);
                    }
                    None
                }
                VK_DOWN => {
                    let count = apps::filter_search(
                        &app.search_index,
                        &app.search_query,
                        LAUNCHER_MAX_ROWS,
                    )
                    .len();
                    if app.search_selected + 1 < count {
                        app.search_selected += 1;
                        app.redraw_launcher(None);
                    }
                    None
                }
                VK_RETURN => {
                    let idx = app.search_selected;
                    app.take_selected_search_result(idx)
                }
                _ => None,
            })
            .flatten();
            if let Some(path) = launch_target {
                apps::launch_path(&path);
            }
            return 0;
        }

        WM_CHAR => {
            let ch = wparam as u32;
            if ch >= 0x20 && ch != 0x7F {
                if let Some(c) = char::from_u32(ch) {
                    with_app(|app| {
                        if app.search_query.len() < 48 {
                            app.search_query.push(c);
                            app.search_selected = 0;
                            app.redraw_launcher(None);
                        }
                    });
                }
            }
            return 0;
        }

        WM_MOUSEMOVE => {
            let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
            let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
            with_app(|app| {
                if !app.tracking_launcher_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                    app.tracking_launcher_mouse = true;
                }
                let count = apps::filter_search(
                    &app.search_index,
                    &app.search_query,
                    LAUNCHER_MAX_ROWS,
                )
                .len();
                let h = launcher_hit_test(x, y, count);
                if h != app.launcher_hover {
                    app.launcher_hover = h;
                    app.redraw_launcher(None);
                }
            });
            return 0;
        }

        WM_MOUSELEAVE => {
            with_app(|app| {
                app.tracking_launcher_mouse = false;
                if app.launcher_hover != LauncherHit::None {
                    app.launcher_hover = LauncherHit::None;
                    if app.launcher_open {
                        app.redraw_launcher(None);
                    }
                }
            });
            return 0;
        }

        WM_SETCURSOR => {
            let interactive =
                with_app_ref(|app| app.launcher_hover != LauncherHit::None).unwrap_or(false);
            let cur = LoadCursorW(null_mut(), if interactive { IDC_HAND } else { IDC_ARROW });
            SetCursor(cur);
            return 1;
        }

        WM_LBUTTONDOWN | WM_LBUTTONUP => {
            if msg == WM_LBUTTONUP {
                let x = to_logical_i32((lparam as i32 & 0xFFFF) as i16 as i32);
                let y = to_logical_i32(((lparam as i32 >> 16) & 0xFFFF) as i16 as i32);
                enum LauncherAction {
                    None,
                    Launch(String),
                    Lock,
                    Sleep,
                    RestoreTaskbar,
                }
                let act = with_app(|app| {
                    let count = apps::filter_search(
                        &app.search_index,
                        &app.search_query,
                        LAUNCHER_MAX_ROWS,
                    )
                    .len();
                    match launcher_hit_test(x, y, count) {
                        LauncherHit::Row(idx) => app
                            .take_selected_search_result(idx)
                            .map(LauncherAction::Launch)
                            .unwrap_or(LauncherAction::None),
                        LauncherHit::LockBtn => {
                            app.close_launcher();
                            LauncherAction::Lock
                        }
                        LauncherHit::SleepBtn => {
                            app.close_launcher();
                            LauncherAction::Sleep
                        }
                        LauncherHit::RestoreTaskbarBtn => {
                            app.close_launcher();
                            LauncherAction::RestoreTaskbar
                        }
                        LauncherHit::None => LauncherAction::None,
                    }
                })
                .unwrap_or(LauncherAction::None);

                match act {
                    LauncherAction::Launch(path) => apps::launch_path(&path),
                    LauncherAction::Lock => {
                        LockWorkStation();
                    }
                    LauncherAction::Sleep => {
                        SetSuspendState(0, 0, 0);
                    }
                    LauncherAction::RestoreTaskbar => taskbar::apply(TaskbarMode::Native),
                    LauncherAction::None => {}
                }
            }
            return 0;
        }

        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let after_update = args.iter().any(|a| a == "--after-update");
    if args.len() >= 2 && !after_update {
        match args[1].as_str() {
            "--install-autostart" => {
                if let Err(e) = autostart::enable() {
                    eprintln!("autostart error: {e}");
                    std::process::exit(1);
                }
                return;
            }
            "--install-autostart-elevated" => {
                if let Err(e) = autostart::enable_with_elevation(true) {
                    eprintln!("autostart elevated error: {e}");
                    std::process::exit(1);
                }
                return;
            }
            "--remove-autostart" => {
                let _ = autostart::disable();
                return;
            }
            "--restore-taskbar" => {
                taskbar::init();
                taskbar::restore();
                return;
            }
            "--render-preview" => {
                if let Some(out_path) = args.get(2) {
                    let s = args
                        .get(3)
                        .and_then(|v| v.parse::<f32>().ok())
                        .unwrap_or(1.0);
                    render_preview_bmp(out_path, s);
                }
                return;
            }
            _ => {}
        }
    }

    // Panic safety net: always restore Windows taskbar and write crash log if anything panics!
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(dir) = std::env::var_os("APPDATA") {
            let p = std::path::PathBuf::from(dir).join("lucent-rust");
            let _ = std::fs::create_dir_all(&p);
            let _ = std::fs::write(p.join("crash.log"), format!("{info}\n"));
        }
        taskbar::restore_for_exit();
        prev_hook(info);
    }));

    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        let restart_progress = after_update.then(|| updater::progress::Progress::open(null_mut(), 98));
        let previous_pid = args.windows(2).find(|pair| pair[0] == "--after-update")
            .and_then(|pair| pair[1].parse().ok());
        if previous_pid.is_some_and(|pid| !updater::wait_for_previous_process(pid)) {
            drop(restart_progress);
            updater::show_restart_failed();
            return;
        }
        let mutex_name = wide("Local\\LucentRustSingleInstance");
        let wait_for_handoff = after_update || updater::has_pending_old_exe();
        let mut retries = if wait_for_handoff { 150 } else { 0 };
        let mutex = loop {
            let handle = CreateMutexW(null(), 0, mutex_name.as_ptr());
            let exists = GetLastError() == ERROR_ALREADY_EXISTS;
            if !handle.is_null() && !exists {
                break handle;
            }
            if !handle.is_null() {
                CloseHandle(handle);
            }
            if !exists || retries == 0 {
                drop(restart_progress);
                if after_update {
                    updater::show_restart_failed();
                }
                return;
            }
            retries -= 1;
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        // Previous instance has exited cleanly — delete any leftover lucent-rust.old.exe now!
        updater::cleanup_stale_old_exe();

        // Hide the native Windows taskbar as early as possible on boot/login so it never flashes!
        let ole_ok = ole_drop::init_ole();
        taskbar::init();
        taskbar::apply(TaskbarMode::CompletelyHidden);

        // Register Explorer restart notification so taskbar stays hidden if Explorer restarts
        let tb_created_msg = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
        WM_TASKBARCREATED.store(tb_created_msg, Ordering::SeqCst);

        let hinst = GetModuleHandleW(null());

        let dock_cls = wide("LucentDockClass");
        let wc_dock = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(dock_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: LoadIconW(hinst, 1usize as *const u16),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: dock_cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc_dock);

        let launcher_cls = wide("LucentLauncherClass");
        let wc_launch = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(launcher_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: launcher_cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc_launch);

        let tray_cls = wide("LucentTrayClass");
        let wc_tray = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(tray_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: tray_cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc_tray);

        let power_cls = wide("LucentPowerClass");
        let wc_power = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(power_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: power_cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc_power);

        let control_cls = wide("LucentControlClass");
        let wc_control = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(control_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: control_cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc_control);

        let calendar_cls = wide("LucentCalendarClass");
        let wc_calendar = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(calendar_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: calendar_cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc_calendar);

        let ai_cls = wide("LucentAiMonitorClass");
        let wc_ai = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(ai_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: ai_cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc_ai);

        let usage_cls = wide("LucentUsageClass");
        let wc_usage = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(usage_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: usage_cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc_usage);

        let opt_cls = wide("LucentOptimizerClass");
        let wc_opt = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(opt_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: opt_cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc_opt);

        let osd_cls = wide("LucentOsdClass");
        let wc_osd = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(osd_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: osd_cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc_osd);

        let rem_cls = wide("LucentReminderClass");
        let wc_rem = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(rem_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: rem_cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc_rem);

        let media_cls = wide("LucentMediaPillClass");
        let wc_media = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(media_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: media_cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc_media);

        let corner_clock_cls = wide("LucentCornerClockClass");
        let wc_corner_clock = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(corner_clock_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: corner_clock_cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc_corner_clock);

        let winlist_cls = wide("LucentWinListClass");
        let wc_winlist = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(winlist_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: winlist_cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc_winlist);

        let preview_brush = CreateSolidBrush(0x001E_1816); // Dark obsidian #16181E frame behind live GPU preview
        let preview_cls = wide("LucentPreviewClass");
        let wc_preview = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(preview_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: preview_brush,
            lpszMenuName: null(),
            lpszClassName: preview_cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc_preview);

        let dock_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            dock_cls.as_ptr(),
            wide("Lucent Rust Dock").as_ptr(),
            WS_POPUP,
            0,
            0,
            680,
            96,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );

        let launcher_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            launcher_cls.as_ptr(),
            wide("Lucent Quick Search").as_ptr(),
            WS_POPUP,
            0,
            0,
            LAUNCHER_W,
            LAUNCHER_H,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );

        let tray_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            tray_cls.as_ptr(),
            wide("Lucent Hidden Icons").as_ptr(),
            WS_POPUP,
            0,
            0,
            200,
            120,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );

        let power_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            power_cls.as_ptr(),
            wide("Lucent Battery & Power").as_ptr(),
            WS_POPUP,
            0,
            0,
            POWER_W,
            POWER_H,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );

        let control_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            control_cls.as_ptr(),
            wide("Lucent Quick Controls").as_ptr(),
            WS_POPUP,
            0,
            0,
            CTRL_W,
            CTRL_H_COMPACT,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );

        let calendar_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            calendar_cls.as_ptr(),
            wide("Lucent Calendar & Focus").as_ptr(),
            WS_POPUP,
            0,
            0,
            CAL_W,
            CAL_H,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );

        let ai_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            ai_cls.as_ptr(),
            wide("Lucent AI Limit Monitor").as_ptr(),
            WS_POPUP,
            0,
            0,
            AI_W,
            AI_H,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );

        let usage_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            usage_cls.as_ptr(),
            wide("Lucent Screen Time").as_ptr(),
            WS_POPUP,
            0,
            0,
            USAGE_W,
            USAGE_H,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );

        let opt_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            opt_cls.as_ptr(),
            wide("Lucent System Health & Optimizer").as_ptr(),
            WS_POPUP,
            0,
            0,
            OPT_W,
            OPT_H,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );

        let osd_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            osd_cls.as_ptr(),
            wide("Lucent OSD").as_ptr(),
            WS_POPUP,
            0,
            0,
            OSD_W,
            OSD_H,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );

        let rem_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            rem_cls.as_ptr(),
            wide("Lucent Reminder Alert").as_ptr(),
            WS_POPUP,
            0,
            0,
            REM_W,
            REM_H,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );

        let media_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            media_cls.as_ptr(),
            wide("Lucent Media Pill").as_ptr(),
            WS_POPUP,
            0,
            0,
            MEDIA_W,
            MEDIA_H,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );

        let corner_clock_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            corner_clock_cls.as_ptr(),
            wide("Lucent Corner Clock").as_ptr(),
            WS_POPUP,
            0,
            0,
            116,
            42,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );

        let winlist_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            winlist_cls.as_ptr(),
            wide("Lucent Window Picker").as_ptr(),
            WS_POPUP,
            0,
            0,
            WINLIST_W,
            180,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );

        let preview_hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            preview_cls.as_ptr(),
            wide("Lucent Live Preview").as_ptr(),
            WS_POPUP | WS_BORDER,
            0,
            0,
            352,
            240,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );
        if !preview_hwnd.is_null() {
            let corner = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                preview_hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                &corner as *const _ as *const c_void,
                std::mem::size_of::<i32>() as u32,
            );
            let border_col: u32 = 0x0058_4B42; // Subtle cool glass border (BGR)
            let _ = DwmSetWindowAttribute(
                preview_hwnd,
                DWMWA_BORDER_COLOR as u32,
                &border_col as *const _ as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
        }

        if dock_hwnd.is_null() {
            taskbar::restore_for_exit();
            CloseHandle(mutex);
            drop(restart_progress);
            if after_update {
                updater::show_restart_failed();
            }
            return;
        }

        // Enable spring-loaded OLE Drag & Drop (hover app/window to switch + drop .exe/.lnk to pin!)
        let dock_ole = ole_ok
            && ole_drop::register_drop_target(dock_hwnd, DropTargetKind::Dock, on_ole_drop_event);
        if ole_ok && !winlist_hwnd.is_null() {
            let _ = ole_drop::register_drop_target(
                winlist_hwnd,
                DropTargetKind::WinList,
                on_ole_drop_event,
            );
        }
        if !dock_ole {
            DragAcceptFiles(dock_hwnd, 1);
            ChangeWindowMessageFilterEx(dock_hwnd, WM_DROPFILES, MSGFLT_ALLOW, null_mut());
            ChangeWindowMessageFilterEx(dock_hwnd, WM_COPYGLOBALDATA, MSGFLT_ALLOW, null_mut());
        }

        // Start hook (original Windows Start Menu by default; Ctrl+Alt+Shift+R restores taskbar; hardware Volume/Caps OSD)
        winkey::start(dock_hwnd, WM_TOGGLE_LAUNCHER, WM_EMERGENCY_RESTORE, WM_OSD_HOTKEY);

        let dock_settings = apps::load_dock_settings();
        media::start_media_watcher(dock_hwnd, WM_MEDIA_WATCH, dock_settings.floating_media_pill);
        media_bridge::set_auto_pip_pref(dock_settings.media_auto_pip);
        media_bridge::start_bridge_server(dock_hwnd, WM_MEDIA_BRIDGE);
        let clock_fmt = ClockFormat {
            use_24h: dock_settings.clock_24h,
            show_seconds: dock_settings.clock_show_seconds,
            show_day: dock_settings.clock_show_day,
            show_year: dock_settings.clock_show_year,
            date_fmt: dock_settings.clock_date_fmt,
        };
        let mut telemetry = Telemetry::new();
        let mut sys = telemetry.read_with_format(clock_fmt, false);
        if let Some((w_on, b_on)) = sysinfo::read_radio_states() {
            sys.wifi_on = w_on;
            sys.bt_on = b_on;
        }
        if sys.wifi_on {
            let (wc, ssid) = sysinfo::read_wifi_state();
            sys.wifi_connected = wc;
            sys.wifi_ssid = ssid;
        }
        if sys.bt_on {
            sys.bt_connected = sysinfo::has_any_bluetooth_connected();
        }
        let screen_rect = resolve_target_monitor_rect(dock_settings.monitor_mode);
        let dpi_scale = monitor_dpi_for_rect(&screen_rect) as f32 / 96.0;
        let ui_scale = (dpi_scale * (dock_settings.dock_size_pct as f32 / 100.0)).clamp(0.75, 3.0);
        set_render_scale(ui_scale);
        set_glass_theme(dock_settings.glass_theme, sysinfo::read_windows_accent_rgb());

        let pinned = apps::load_pinned();
        let items = apps::collect_dock_items(&pinned);
        let sw_logical = ((screen_rect.right - screen_rect.left) as f32 / ui_scale).floor() as i32;
        let metrics = DockMetrics::compute(
            items.len(),
            sys.battery_pct.is_some(),
            sw_logical,
            clock_w_for_format(clock_fmt),
        );
        let scales = vec![1.0; items.len()];
        let scale_springs = vec![Spring::icon_mag(1.0); items.len()];
        let target_scales = vec![1.0; items.len()];
        let (ty, tm, td, _, _, _, _) = sysinfo::read_local_datetime();
        let today = Ymd {
            year: ty,
            month: tm,
            day: td,
        };

        APP.with(|a| {
            *a.borrow_mut() = Some(DockApp {
                dock_hwnd,
                launcher_hwnd,
                tray_hwnd,
                power_hwnd,
                control_hwnd,
                calendar_hwnd,
                ai_hwnd,
                usage_hwnd,
                opt_hwnd,
                osd_hwnd,
                rem_hwnd,
                media_hwnd,
                corner_clock_hwnd,
                winlist_hwnd,
                preview_hwnd,
                preview_brush,
                text: TextPainter::new(),
                telemetry,
                sys,
                icons: IconCache::new(),
                pinned,
                items,
                metrics,
                scales,
                scale_springs,
                target_scales,
                dock_slide_spring: Spring::dock_slide(0.0),
                popup_spring: Spring::popup(1.0),
                popup_anim_kind: PopupAnimKind::None,
                popup_anim_pos: (0, 0),
                screen_rect,
                hover: DockHit::None,
                cursor_x: 0.0,
                cursor_inside: false,
                tracking_mouse: false,
                animating: false,
                last_anim: Instant::now(),
                auto_hide_dock: dock_settings.auto_hide_dock,
                dock_size_pct: dock_settings.dock_size_pct,
                show_pin_tab: dock_settings.show_pin_tab,
                custom_calendar: dock_settings.custom_calendar,
                clock_fmt,
                focus_auto_dnd: dock_settings.focus_auto_dnd,
                reminder_popups: dock_settings.reminder_popups,
                reminder_chime: dock_settings.reminder_chime,
                reminder_pos: dock_settings.reminder_pos,
                reminder_snooze_mins: dock_settings.reminder_snooze_mins,
                floating_media_pill: dock_settings.floating_media_pill,
                media_lyrics_mode: dock_settings.media_lyrics_mode,
                media_auto_pip: dock_settings.media_auto_pip,
                media_speed_max_x10: dock_settings.media_speed_max_x10,
                media_ambient_glow: dock_settings.media_ambient_glow,
                media_click_focus: dock_settings.media_click_focus,
                media_always_show: dock_settings.media_always_show,
                media_dock_edge: dock_settings.media_dock_edge,
                media_top_x_pct: dock_settings.media_top_x_pct,
                media_side_y_pct: dock_settings.media_side_y_pct,
                show_corner_clock: dock_settings.show_corner_clock,
                opt_eco_mode: dock_settings.opt_eco_mode,
                opt_timer_throttle: dock_settings.opt_timer_throttle,
                opt_trim_ram: dock_settings.opt_trim_ram,
                opt_auto_restore: dock_settings.opt_auto_restore,
                opt_clean_temp: dock_settings.opt_clean_temp,
                opt_auto_eco_battery: dock_settings.opt_auto_eco_battery,
                opt_auto_boost_fullscreen: dock_settings.opt_auto_boost_fullscreen,
                auto_eco_battery_applied: false,
                auto_boost_fs_applied: false,
                glass_theme: dock_settings.glass_theme,
                monitor_mode: dock_settings.monitor_mode,
                keep_awake: KeepAwakeState::new(),
                net_meter: NetSpeedMeter::new(),
                net_speed: NetSpeedSample::default(),
                audio_mixer: AudioMixerSnapshot::default(),
                dock_audio_ind: DockAudioIndicators::default(),
                audio_drag_app_idx: None,
                ole_drag_active: false,
                ole_drag_pinnable: false,
                ole_drag_app_idx: None,
                ole_drag_win_idx: None,
                ole_drag_since: Instant::now(),
                ole_drag_triggered: false,
                ui_scale,
                dock_hidden_for_fullscreen: false,
                dock_slide: 0.0,
                dock_slide_target: 0.0,
                last_dock_active: Instant::now(),
                menu_open: false,
                vol_click_pending: false,
                bat_click_pending: false,
                term_click_pending: false,
                stats_click_pending: false,
                start_click_pending: false,
                last_external_fg_hwnd: null_mut(),
                drag: None,
                context_app_idx: None,
                launcher_open: false,
                last_launcher_close: Instant::now() - std::time::Duration::from_secs(5),
                search_index: Vec::new(),
                search_query: String::new(),
                search_selected: 0,
                launcher_hover: LauncherHit::None,
                tracking_launcher_mouse: false,
                tray_open: false,
                last_tray_close: Instant::now() - std::time::Duration::from_secs(5),
                tray_entries: Vec::new(),
                tray_drives: Vec::new(),
                tray_drives_expanded: dock_settings.tray_drives_expanded,
                tray_hover: TrayHit::None,
                tracking_tray_mouse: false,
                power_open: false,
                last_power_close: Instant::now() - std::time::Duration::from_secs(5),
                power_hover: PowerHit::None,
                power_confirm: None,
                brightness_dragging: false,
                tracking_power_mouse: false,
                control_open: false,
                control_page: ControlPage::Main,
                control_expanded: false,
                last_control_close: Instant::now() - std::time::Duration::from_secs(5),
                control_hover: ControlHit::None,
                volume_dragging: false,
                tracking_control_mouse: false,
                wifi_networks: Vec::new(),
                bt_devices: Vec::new(),
                control_sub_scroll: 0,
                control_status: String::new(),
                wifi_pw_ssid: None,
                wifi_pw_text: String::new(),
                bt_op_gen: 0,
                bt_op_busy: false,
                wifi_op_gen: 0,
                wifi_op_busy: false,
                speed_handle: None,
                speed_snapshot: SpeedTestSnapshot::default(),
                speed_gen: 0,
                speed_return_page: ControlPage::Main,
                radio_poll_ticks: 0,
                calendar_open: false,
                last_calendar_close: Instant::now() - std::time::Duration::from_secs(5),
                calendar_page: CalendarPage::Main,
                calendar_view_year: today.year,
                calendar_view_month: today.month,
                calendar_selected: today,
                calendar_hover: CalendarHit::None,
                tracking_calendar_mouse: false,
                calendar_notes: CalendarNotes::load(),
                calendar_rem_scroll: 0,
                calendar_picked_time: None,
                calendar_time_picker_open: false,
                calendar_expanded_note_id: None,
                calendar_editing_note_id: None,
                calendar_note_editing: false,
                calendar_note_select_all: false,
                calendar_note_draft: String::new(),
                calendar_copied_until: None,
                calendar_last_note_click: None,
                calc_expr: String::new(),
                calc_copied_until: None,
                focus_timer: FocusTimer::new(),
                rem_open: false,
                rem_item: None,
                rem_hover: ReminderPopupHit::None,
                rem_spring: Spring::osd(0.0),
                tracking_rem_mouse: false,
                media: MediaSnapshot::default(),
                media_gen: 0,
                media_pill_shown: false,
                media_pill_hovered: false,
                media_pill_hover: MediaPillHit::None,
                media_reveal_spring: Spring::osd(0.0),
                media_expand_spring: Spring::popup(0.0),
                media_eq_phase: 0.0,
                media_paused_since: None,
                media_dismissed_title: None,
                media_seek_drag_ms: None,
                media_fg_ticks: 0,
                tracking_media_mouse: false,
                media_drawer: MediaDrawerMode::Closed,
                media_drawer_mouse_was_down: false,
                media_speed_rate: 1.0,
                media_speed_dragging: false,
                media_lyrics: None,
                media_lyrics_key: String::new(),
                media_lyrics_gen: 0,
                media_bridge: media_bridge::BridgeState::default(),
                media_was_source_fg: false,
                media_auto_pip_sent_title: None,
                media_pos_drag_start: None,
                media_pos_dragging: false,
                osd: OsdState::new(),
                osd_shown: false,
                ai_open: false,
                last_ai_close: Instant::now() - std::time::Duration::from_secs(5),
                ai_page: AiPage::Monitor,
                ai_hover: AiHit::None,
                ai_scroll: 0,
                ai_gen: [0; 4],
                tracking_ai_mouse: false,
                ai_cfg: aimonitor::load_config(),
                ai_auth: [AuthStatus::Missing; 4],
                ai_cli_installed: [true; 4],
                ai_quotas: aimonitor::load_cached_quotas(),
                grok_field: GrokField::None,
                grok_team_draft: String::new(),
                grok_key_draft: String::new(),
                peek_timer_ms: 0,
                popup_opened_at: Instant::now() - std::time::Duration::from_secs(5),
                ai_cli_scan_started: false,
                ai_lowest_pct: None,
                ai_tooltip_cache: None,
                ai_reset_notified: Vec::new(),
                ai_low_notified: Vec::new(),
                usage_open: false,
                last_usage_close: Instant::now() - std::time::Duration::from_secs(5),
                usage_hover: UsageHit::None,
                tracking_usage_mouse: false,
                screentime: ScreenTimeTracker::load(),
                opt_open: false,
                last_opt_close: Instant::now() - std::time::Duration::from_secs(5),
                opt_page: OptPage::Main,
                opt_hover: OptHit::None,
                tracking_opt_mouse: false,
                opt_sort_by: OptSortBy::Ram,
                opt_mem: MemHealth::default(),
                opt_power_actual: PowerMode::Balanced,
                opt_power_effective: PowerMode::Balanced,
                opt_top_apps: Vec::new(),
                opt_status_msg: String::new(),
                opt_status_is_result: false,
                optimizer: OptimizerEngine::new(),
                winlist_open: false,
                winlist_by_hover: false,
                last_winlist_close: Instant::now() - std::time::Duration::from_secs(5),
                winlist_last_hover: Instant::now(),
                winlist_app_key: String::new(),
                winlist_app_label: String::new(),
                winlist_launch_path: String::new(),
                winlist_entries: Vec::new(),
                winlist_hover: WinListHit::None,
                winlist_rect: (0, 0, 0, 0),
                winlist_pending_idx: None,
                tracking_winlist_mouse: false,
                preview_open: false,
                preview_from_dock: false,
                preview_thumb: 0,
                preview_target_hwnd: null_mut(),
                preview_rect: (0, 0, 0, 0),
                preview_logical_w: 240,
                preview_last_hover: Instant::now(),
                preview_title: String::new(),
                preview_app_key: String::new(),
                preview_launch_path: String::new(),
                preview_close_hover: false,
                tracking_preview_mouse: false,
                preview_pending_row: None,
                single_preview_pending_idx: None,
                dock_dib: DibSurface::empty(),
                launcher_dib: DibSurface::empty(),
                tray_dib: DibSurface::empty(),
                power_dib: DibSurface::empty(),
                control_dib: DibSurface::empty(),
                calendar_dib: DibSurface::empty(),
                ai_dib: DibSurface::empty(),
                usage_dib: DibSurface::empty(),
                opt_dib: DibSurface::empty(),
                osd_dib: DibSurface::empty(),
                rem_dib: DibSurface::empty(),
                media_dib: DibSurface::empty(),
                corner_clock_dib: DibSurface::empty(),
                corner_clock_shown: false,
                corner_clock_alpha: 0,
                corner_clock_pos: (0, 0),
                corner_clock_last_key: (String::new(), String::new(), None, false, 0, 0),
                winlist_dib: DibSurface::empty(),
                preview_hdr_dib: DibSurface::empty(),
                last_dock_rect: (0, 0, 0, 0),
                dock_shown: false,
            });
        });

        with_app(|app| {
            let (low_pct, tip) = aimonitor::dock_ai_summary(&app.ai_cfg, &app.ai_quotas);
            app.ai_lowest_pct = low_pct;
            app.ai_tooltip_cache = tip;
            app.redraw_dock();
        });
        // Release one-time COM / Shell / icon-extraction startup pages back to OS standby list
        trim_working_set();

        // Gentle 1 Hz poll for live clock/stats/apps + adaptive edge-peek timer (0 Hz when pinned & idle!)
        SetTimer(dock_hwnd, TIMER_POLL, 1000, None);
        with_app(|app| app.sync_peek_timer());
        drop(restart_progress);
        if after_update {
            updater::show_update_complete();
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        winkey::stop();
        taskbar::restore_for_exit();
        if ole_ok {
            ole_drop::uninit_ole();
        }
        CloseHandle(mutex);
    }
}

/// Post-borrow action returned by OLE drop-target handlers (runs outside `APP` RefCell borrow).
enum OlePost {
    None,
    Bring(HWND),
    Pin(Vec<(String, String)>),
}

impl DockApp {
    unsafe fn handle_dock_ole_over(&mut self, screen_x: i32, screen_y: i32) -> (u32, OlePost) {
        let mut pt = POINT {
            x: screen_x,
            y: screen_y,
        };
        ScreenToClient(self.dock_hwnd, &mut pt);
        let lx = to_logical_f32(pt.x);
        let ly = to_logical_f32(pt.y);

        self.ole_drag_active = true;
        self.cursor_inside = true;
        self.cursor_x = lx;
        self.last_dock_active = Instant::now();
        if self.dock_slide_target != 0.0 {
            self.dock_slide_target = 0.0;
        }

        let hit = self.metrics.hit_test(lx, ly, self.show_pin_tab);
        let prev_hover = self.hover;
        self.hover = hit;
        self.update_hover_targets();
        self.start_anim();

        let eff = if self.ole_drag_pinnable {
            DROPEFFECT_LINK
        } else {
            DROPEFFECT_NONE
        };

        if let DockHit::App(idx) = hit {
            let has_windows = self
                .items
                .get(idx)
                .is_some_and(|it| !it.hwnds.is_empty());
            if has_windows {
                if self.ole_drag_app_idx != Some(idx) {
                    self.ole_drag_app_idx = Some(idx);
                    self.ole_drag_win_idx = None;
                    self.ole_drag_since = Instant::now();
                    self.ole_drag_triggered = false;
                    self.redraw_dock();
                } else if !self.ole_drag_triggered && self.ole_drag_since.elapsed().as_millis() >= 400
                {
                    self.ole_drag_triggered = true;
                    if let Some(item) = self.items.get(idx).cloned() {
                        if item.hwnds.len() >= 2 {
                            self.open_winlist(idx, true);
                        } else if let Some(&h) = item.hwnds.first() {
                            self.redraw_dock();
                            return (eff, OlePost::Bring(h));
                        }
                    }
                } else if prev_hover != hit {
                    self.redraw_dock();
                }
                return (eff, OlePost::None);
            }
        }

        if self.ole_drag_app_idx.take().is_some() || prev_hover != hit {
            self.ole_drag_triggered = false;
            self.redraw_dock();
        }
        (eff, OlePost::None)
    }

    unsafe fn handle_winlist_ole_over(&mut self, screen_x: i32, screen_y: i32) -> (u32, OlePost) {
        if !self.winlist_open {
            return (DROPEFFECT_NONE, OlePost::None);
        }
        let mut pt = POINT {
            x: screen_x,
            y: screen_y,
        };
        ScreenToClient(self.winlist_hwnd, &mut pt);
        let lx = to_logical_i32(pt.x);
        let ly = to_logical_i32(pt.y);

        self.ole_drag_active = true;
        self.winlist_last_hover = Instant::now();
        self.last_dock_active = Instant::now();

        let hit = winlist_popup_hit_test(lx, ly, self.winlist_entries.len());
        let row_opt = match hit {
            WinListHit::Row(i) | WinListHit::CloseRow(i) => Some(i),
            WinListHit::None | WinListHit::NewWindow | WinListHit::CloseAll => None,
        };

        if let Some(row_idx) = row_opt {
            if self.winlist_hover != WinListHit::Row(row_idx) {
                self.winlist_hover = WinListHit::Row(row_idx);
                if let Some(entry) = self.winlist_entries.get(row_idx).cloned() {
                    self.show_preview_hwnd(entry.hwnd, false, None);
                }
            }
            if self.ole_drag_win_idx != Some(row_idx) {
                self.ole_drag_win_idx = Some(row_idx);
                self.ole_drag_app_idx = None;
                self.ole_drag_since = Instant::now();
                self.ole_drag_triggered = false;
                self.redraw_winlist(None);
                self.start_anim();
            } else if !self.ole_drag_triggered && self.ole_drag_since.elapsed().as_millis() >= 350
            {
                self.ole_drag_triggered = true;
                if let Some(entry) = self.winlist_entries.get(row_idx).cloned() {
                    self.ole_drag_active = false;
                    self.ole_drag_win_idx = None;
                    self.close_winlist();
                    return (DROPEFFECT_NONE, OlePost::Bring(entry.hwnd));
                }
            }
        } else if self.ole_drag_win_idx.take().is_some() {
            self.ole_drag_triggered = false;
            self.winlist_hover = WinListHit::None;
            self.redraw_winlist(None);
        }
        (DROPEFFECT_NONE, OlePost::None)
    }
}

/// Handles OLE `IDropTarget` events for both the dock and the Multi-Window Picker.
fn on_ole_drop_event(kind: DropTargetKind, ev: OleDropEvent) -> u32 {

    let (effect, post) = with_app(|app| unsafe {
        match (kind, ev) {
            (
                DropTargetKind::Dock,
                OleDropEvent::Enter {
                    screen_x,
                    screen_y,
                    has_pinnable_files,
                },
            ) => {
                app.ole_drag_pinnable = has_pinnable_files;
                app.handle_dock_ole_over(screen_x, screen_y)
            }
            (DropTargetKind::Dock, OleDropEvent::Over { screen_x, screen_y }) => {
                app.handle_dock_ole_over(screen_x, screen_y)
            }
            (DropTargetKind::Dock, OleDropEvent::Leave) => {
                app.ole_drag_app_idx = None;
                app.ole_drag_triggered = false;
                app.ole_drag_active = app.ole_drag_win_idx.is_some();
                app.cursor_inside = false;
                app.hover = DockHit::None;
                app.update_hover_targets();
                app.start_anim();
                app.redraw_dock();
                (DROPEFFECT_NONE, OlePost::None)
            }
            (DropTargetKind::Dock, OleDropEvent::Drop { files, .. }) => {
                app.ole_drag_active = false;
                app.ole_drag_pinnable = false;
                app.ole_drag_app_idx = None;
                app.ole_drag_win_idx = None;
                app.ole_drag_triggered = false;
                app.cursor_inside = false;
                app.hover = DockHit::None;
                app.update_hover_targets();
                app.start_anim();
                app.redraw_dock();
                let mut resolved = Vec::new();
                for path in files {
                    if let Some(pair) = apps::resolve_dropped_app(&path) {
                        resolved.push(pair);
                    }
                }
                let eff = if resolved.is_empty() {
                    DROPEFFECT_NONE
                } else {
                    DROPEFFECT_LINK
                };
                (eff, OlePost::Pin(resolved))
            }
            (
                DropTargetKind::WinList,
                OleDropEvent::Enter {
                    screen_x,
                    screen_y,
                    ..
                },
            )
            | (DropTargetKind::WinList, OleDropEvent::Over { screen_x, screen_y }) => {
                app.handle_winlist_ole_over(screen_x, screen_y)
            }
            (DropTargetKind::WinList, OleDropEvent::Leave)
            | (DropTargetKind::WinList, OleDropEvent::Drop { .. }) => {
                app.ole_drag_win_idx = None;
                app.ole_drag_triggered = false;
                app.ole_drag_active = app.ole_drag_app_idx.is_some();
                if app.winlist_open {
                    app.winlist_hover = WinListHit::None;
                    app.redraw_winlist(None);
                }
                (DROPEFFECT_NONE, OlePost::None)
            }
        }
    })
    .unwrap_or((DROPEFFECT_NONE, OlePost::None));

    match post {
        OlePost::Bring(hwnd) => apps::bring_window_for_drop(hwnd),
        OlePost::Pin(items) => {
            if !items.is_empty() {
                with_app(|app| unsafe {
                    for (label, path) in items {
                        app.pin_app_path(label, path);
                    }
                });
            }
        }
        OlePost::None => {}
    }
    effect
}

fn render_preview_bmp(path: &str, preview_scale: f32) {
    set_render_scale(preview_scale);
    let w: i32 = scale_px(1280);
    let h: i32 = scale_px(540);
    let make_bg_h = |bh: i32| -> Vec<u8> {
        let mut bg = vec![0u8; (w * bh * 4) as usize];
        // Stylized dark-teal & deep-indigo desktop wallpaper gradient
        for y in 0..bh {
            let fy = y as f32 / bh as f32;
            for x in 0..w {
                let fx = x as f32 / w as f32;
                let glow1 =
                    (1.0 - ((fx - 0.25).powi(2) + (fy - 0.42).powi(2)).sqrt() * 1.45).max(0.0);
                let glow2 =
                    (1.0 - ((fx - 0.78).powi(2) + (fy - 0.62).powi(2)).sqrt() * 1.35).max(0.0);
                let r = (14.0 + glow1 * 38.0 + glow2 * 52.0 + fy * 12.0).min(255.0) as u8;
                let g = (20.0 + glow1 * 76.0 + glow2 * 26.0 + fy * 16.0).min(255.0) as u8;
                let b = (34.0 + glow1 * 96.0 + glow2 * 84.0 + (1.0 - fy) * 18.0).min(255.0) as u8;
                let idx = ((y * w + x) * 4) as usize;
                bg[idx] = b;
                bg[idx + 1] = g;
                bg[idx + 2] = r;
                bg[idx + 3] = 255;
            }
        }
        bg
    };
    let make_bg = || make_bg_h(h);

    // Privacy-safe demo dock items (standard Windows apps only, no personal windows or PFPs)
    let mut demo_pinned: Vec<(String, String)> = vec![
        ("File Explorer".into(), "C:\\Windows\\explorer.exe".into()),
    ];
    for (name, candidates) in [
        (
            "Google Chrome",
            &[
                "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
                "C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe",
            ][..],
        ),
        (
            "Microsoft Edge",
            &["C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe"][..],
        ),
        ("Notepad", &["C:\\Windows\\System32\\notepad.exe"][..]),
        ("Task Manager", &["C:\\Windows\\System32\\Taskmgr.exe"][..]),
    ] {
        if let Some(p) = candidates.iter().find(|p| std::path::Path::new(p).exists()) {
            demo_pinned.push((name.into(), (*p).into()));
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let wt = format!("{local}\\Microsoft\\WindowsApps\\wt.exe");
        if std::path::Path::new(&wt).exists() {
            demo_pinned.push(("Terminal".into(), wt));
        }
    }
    let items: Vec<DockItem> = demo_pinned
        .into_iter()
        .enumerate()
        .map(|(i, (label, lp))| DockItem {
            key: lp.to_ascii_lowercase(),
            label,
            launch_path: lp,
            pinned: true,
            hwnds: if i == 1 {
                vec![1 as HWND, 2 as HWND]
            } else if i == 0 || i == 2 {
                vec![3 as HWND]
            } else {
                Vec::new()
            },
            active: i == 1,
            profile_aumid: None,
            live_hicon: 0,
        })
        .collect();

    let metrics = DockMetrics::compute(items.len(), true, 1280, 82.0);
    let mut scales = vec![1.0f32; items.len()];
    if items.len() > 2 {
        scales[0] = 0.92;
        scales[1] = 1.24;
        scales[2] = 0.92;
    }

    let sys_demo = SysSnapshot {
        cpu_pct: 6,
        ram_pct: 42,
        battery_pct: Some(78),
        charging: false,
        battery_life_secs: Some(4 * 3600 + 25 * 60),
        energy_saver: false,
        night_light: true,
        dnd_on: false,
        brightness_pct: Some(72),
        wifi_on: true,
        wifi_connected: true,
        wifi_ssid: "Home_5G".to_string(),
        bt_on: true,
        bt_connected: true,
        volume_pct: 64,
        muted: false,
        time_str: "2:15 PM".to_string(),
        date_str: "Mon, Dec 14".to_string(),
    };

    let demo_nets = vec![
        sysinfo::WifiNetwork {
            ssid: "Home_5G".to_string(),
            profile_name: "Home_5G".to_string(),
            signal_pct: 96,
            secured: true,
            connected: true,
            has_profile: true,
        },
        sysinfo::WifiNetwork {
            ssid: "Studio_WiFi".to_string(),
            profile_name: "Studio_WiFi".to_string(),
            signal_pct: 74,
            secured: true,
            connected: false,
            has_profile: true,
        },
        sysinfo::WifiNetwork {
            ssid: "Workspace_5G".to_string(),
            profile_name: String::new(),
            signal_pct: 58,
            secured: true,
            connected: false,
            has_profile: false,
        },
        sysinfo::WifiNetwork {
            ssid: "Cafe_Guest".to_string(),
            profile_name: String::new(),
            signal_pct: 42,
            secured: false,
            connected: false,
            has_profile: false,
        },
    ];
    let demo_bt = vec![
        BtDevice {
            name: "WH-1000XM5".to_string(),
            address: 0,
            connected: true,
            is_audio: true,
            battery_pct: Some(86),
        },
        BtDevice {
            name: "Studio Buds Pro".to_string(),
            address: 1,
            connected: false,
            is_audio: true,
            battery_pct: None,
        },
        BtDevice {
            name: "Keychron K2".to_string(),
            address: 2,
            connected: false,
            is_audio: false,
            battery_pct: None,
        },
    ];
    let demo_media = MediaSnapshot {
        has_session: true,
        playing: true,
        title: "Midnight City".to_string(),
        artist: "M83".to_string(),
        ..MediaSnapshot::default()
    };
    let no_media = MediaSnapshot::default();
    let demo_speed = SpeedTestSnapshot {
        phase: SpeedPhase::Done,
        progress: 1.0,
        hero_mbps: 248.0,
        download_mbps: Some(248.0),
        upload_mbps: Some(112.0),
        idle_ms: Some(11.0),
        loaded_ms: Some(24.0),
        error_msg: String::new(),
    };

    let composite = |dst: &mut [u8], dw: i32, dh: i32, src: &[u8], sw: i32, sh: i32, ox: i32, oy: i32| {
        for sy in 0..sh {
            let dy = oy + sy;
            if dy < 0 || dy >= dh {
                continue;
            }
            for sx in 0..sw {
                let dx = ox + sx;
                if dx < 0 || dx >= dw {
                    continue;
                }
                let si = ((sy * sw + sx) * 4) as usize;
                let sa = src[si + 3] as f32 / 255.0;
                if sa <= 0.0 {
                    continue;
                }
                let inv = 1.0 - sa;
                let di = ((dy * dw + dx) * 4) as usize;
                dst[di] = (src[si] as f32 + dst[di] as f32 * inv).min(255.0) as u8;
                dst[di + 1] = (src[si + 1] as f32 + dst[di + 1] as f32 * inv).min(255.0) as u8;
                dst[di + 2] = (src[si + 2] as f32 + dst[di + 2] as f32 * inv).min(255.0) as u8;
            }
        }
    };

    let write_bmp_h = |out_path: &str, bh: i32, bg: &[u8]| {
        let img_bytes = (w * bh * 4) as u32;
        let file_size = 54 + img_bytes;
        let mut bmp = Vec::with_capacity(file_size as usize);
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&file_size.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&54u32.to_le_bytes());
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&w.to_le_bytes());
        bmp.extend_from_slice(&(-bh).to_le_bytes());
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&32u16.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&img_bytes.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(bg);
        let _ = std::fs::write(out_path, bmp);
    };
    let write_bmp = |out_path: &str, bg: &[u8]| write_bmp_h(out_path, h, bg);

    let mut icons = IconCache::new();
    let dock_pw = scale_px(metrics.canvas_w);
    let dock_ph = scale_px(metrics.canvas_h);
    let mut dock_buf = vec![0u8; (dock_pw * dock_ph * 4) as usize];
    let (cw_m, ch_m) = control_popup_size(ControlPage::Main, false, true);
    let (cw_e, ch_e) = control_popup_size(ControlPage::Main, true, false);
    let (cw_s, ch_s) = control_popup_size(ControlPage::Wifi, false, false);
    let (cw_mp, ch_mp) = (scale_px(cw_m), scale_px(ch_m));
    let (cw_ep, ch_ep) = (scale_px(cw_e), scale_px(ch_e));
    let (cw_sp, ch_sp) = (scale_px(cw_s), scale_px(ch_s));
    let (pw_p, ph_p) = (scale_px(POWER_W), scale_px(POWER_H));
    let mut ctrl_main = vec![0u8; (cw_mp * ch_mp * 4) as usize];
    let mut ctrl_exp = vec![0u8; (cw_ep * ch_ep * 4) as usize];
    let mut ctrl_wifi = vec![0u8; (cw_sp * ch_sp * 4) as usize];
    let mut ctrl_bt = vec![0u8; (cw_sp * ch_sp * 4) as usize];
    let mut ctrl_speed = vec![0u8; (cw_sp * ch_sp * 4) as usize];
    let mut power_buf = vec![0u8; (pw_p * ph_p * 4) as usize];

    let dock_x = (w - dock_pw) / 2;
    let dock_y = h - dock_ph - scale_px(DOCK_BOTTOM_MARGIN);
    let pill_y_p = scale_px(metrics.pill_y);

    unsafe {
        let text = TextPainter::new();

        // Image 1: Hero Showcase (Quick Controls + Now Playing + Inline Wi-Fi + Built-in Speed Test + Dock)
        render_dock(
            &mut dock_buf,
            &metrics,
            &items,
            &mut icons,
            &scales,
            &sys_demo,
            DockHit::Volume,
            true,
            true,
            false,
            false,
            false,
            true,
            false,
            false,
            false,
            None,
            false,
            None,
            Some(84),
            None,
            &DockAudioIndicators::default(),
            &text,
        );
        let demo_audio = AudioMixerSnapshot::default();
        let demo_net = NetSpeedSample {
            rx_bytes_per_sec: 14.2 * 1024.0 * 1024.0,
            tx_bytes_per_sec: 1.8 * 1024.0 * 1024.0,
        };
        render_control_popup(
            &mut ctrl_main,
            &sys_demo,
            ControlPage::Main,
            ControlHit::SpeedTest,
            false,
            &demo_nets,
            &demo_bt,
            0,
            "",
            None,
            0,
            &demo_speed,
            &demo_media,
            &demo_audio,
            &demo_net,
            &text,
        );
        render_control_popup(
            &mut ctrl_wifi,
            &sys_demo,
            ControlPage::Wifi,
            ControlHit::SubItem(1),
            false,
            &demo_nets,
            &demo_bt,
            0,
            "",
            None,
            0,
            &demo_speed,
            &no_media,
            &demo_audio,
            &demo_net,
            &text,
        );
        render_control_popup(
            &mut ctrl_speed,
            &sys_demo,
            ControlPage::SpeedTest,
            ControlHit::None,
            false,
            &demo_nets,
            &demo_bt,
            0,
            "",
            None,
            0,
            &demo_speed,
            &no_media,
            &demo_audio,
            &demo_net,
            &text,
        );

        let mut bg1 = make_bg();
        composite(&mut bg1, w, h, &ctrl_main, cw_mp, ch_mp, scale_px(45), dock_y + pill_y_p - ch_mp + scale_px(4));
        composite(&mut bg1, w, h, &ctrl_wifi, cw_sp, ch_sp, scale_px(460), dock_y + pill_y_p - ch_sp + scale_px(4));
        composite(&mut bg1, w, h, &ctrl_speed, cw_sp, ch_sp, scale_px(875), dock_y + pill_y_p - ch_sp + scale_px(4));
        composite(&mut bg1, w, h, &dock_buf, dock_pw, dock_ph, dock_x, dock_y);
        write_bmp(path, &bg1);

        // Image 2: Power & Controls Showcase (Battery/Brightness/NightLight + Expanded Quick Controls + Bluetooth + Pinned Dock)
        let mut sys_es = sys_demo.clone();
        sys_es.energy_saver = true;
        render_dock(
            &mut dock_buf,
            &metrics,
            &items,
            &mut icons,
            &vec![1.0f32; items.len()],
            &sys_es,
            DockHit::Battery,
            false,
            true,
            false,
            false,
            true,
            false,
            false,
            false,
            false,
            None,
            false,
            None,
            Some(84),
            None,
            &DockAudioIndicators::default(),
            &text,
        );
        render_power_popup(&mut power_buf, &sys_es, PowerHit::Brightness, None, true, "15m", &text);
        render_control_popup(
            &mut ctrl_exp,
            &sys_demo,
            ControlPage::Main,
            ControlHit::More,
            true,
            &demo_nets,
            &demo_bt,
            0,
            "",
            None,
            0,
            &demo_speed,
            &no_media,
            &demo_audio,
            &demo_net,
            &text,
        );
        render_control_popup(
            &mut ctrl_bt,
            &sys_demo,
            ControlPage::Bluetooth,
            ControlHit::SubItem(1),
            false,
            &demo_nets,
            &demo_bt,
            0,
            "",
            None,
            0,
            &demo_speed,
            &no_media,
            &demo_audio,
            &demo_net,
            &text,
        );

        let mut bg2 = make_bg();
        composite(&mut bg2, w, h, &power_buf, pw_p, ph_p, scale_px(40), dock_y + pill_y_p - ph_p + scale_px(4));
        composite(&mut bg2, w, h, &ctrl_exp, cw_ep, ch_ep, scale_px(460), dock_y + pill_y_p - ch_ep + scale_px(4));
        composite(&mut bg2, w, h, &ctrl_bt, cw_sp, ch_sp, scale_px(875), dock_y + pill_y_p - ch_sp + scale_px(4));
        composite(&mut bg2, w, h, &dock_buf, dock_pw, dock_ph, dock_x, dock_y);

        let alt_path = if let Some(stem) = path.strip_suffix(".bmp") {
            format!("{stem}_power.bmp")
        } else {
            format!("{path}_power.bmp")
        };
        write_bmp(&alt_path, &bg2);

        // Image 3: Custom Calendar & Focus + Clock Format Showcase
        let cal_pw = scale_px(CAL_W);
        let cal_ph = scale_px(CAL_H);
        let mut cal_main_buf = vec![0u8; (cal_pw * cal_ph * 4) as usize];
        let mut cal_fmt_buf = vec![0u8; (cal_pw * cal_ph * 4) as usize];
        let demo_today = Ymd { year: 2026, month: 12, day: 14 };
        let demo_sel = Ymd { year: 2026, month: 12, day: 14 };
        let mut demo_notes = CalendarNotes::empty();
        demo_notes.insert_mem(demo_today, "Ship Lucent Rust v2.1.0", true, Some((10, 0)));
        demo_notes.insert_mem(demo_today, "Team design sync", false, Some((14, 30)));
        demo_notes.insert_mem(demo_today, "Deploy release build", false, Some((17, 0)));
        demo_notes.insert_mem(demo_today, "Update changelog notes", false, None);
        demo_notes.insert_mem(
            Ymd { year: 2026, month: 12, day: 25 },
            "Holiday break",
            false,
            None,
        );
        let mut demo_focus = FocusTimer::new();
        demo_focus.duration_mins = 35;
        demo_focus.remaining_secs = 26 * 60 + 18;
        demo_focus.running = true;
        let mut sys_cal = sys_demo.clone();
        sys_cal.dnd_on = true;
        sys_cal.time_str = "2:15:32 PM".to_string();
        let demo_fmt = ClockFormat {
            use_24h: false,
            show_seconds: true,
            show_day: true,
            show_year: false,
            date_fmt: 0,
        };
        let cal_metrics = DockMetrics::compute(
            items.len(),
            true,
            1280,
            clock_w_for_format(demo_fmt),
        );
        let cal_dock_pw = scale_px(cal_metrics.canvas_w);
        let cal_dock_ph = scale_px(cal_metrics.canvas_h);
        let mut cal_dock_buf = vec![0u8; (cal_dock_pw * cal_dock_ph * 4) as usize];
        render_dock(
            &mut cal_dock_buf,
            &cal_metrics,
            &items,
            &mut icons,
            &vec![1.0f32; items.len()],
            &sys_cal,
            DockHit::None,
            false,
            true,
            false,
            false,
            false,
            false,
            true,
            false,
            false,
            Some("26:18"),
            false,
            None,
            Some(84),
            None,
            &DockAudioIndicators::default(),
            &text,
        );
        render_calendar_popup(
            &mut cal_main_buf,
            CalendarPage::Main,
            2026,
            12,
            demo_today,
            demo_sel,
            "2:15:32 PM",
            &sys_cal,
            demo_fmt,
            &demo_notes,
            0,
            Some((14, 30)),
            false,
            None,
            None,
            false,
            false,
            "",
            false,
            &demo_focus,
            true,
            true,
            true,
            0,
            5,
            "",
            None,
            false,
            CalendarHit::None,
            &text,
        );
        render_calendar_popup(
            &mut cal_fmt_buf,
            CalendarPage::Format,
            2026,
            12,
            demo_today,
            demo_sel,
            "2:15:32 PM",
            &sys_cal,
            demo_fmt,
            &demo_notes,
            0,
            None,
            false,
            None,
            None,
            false,
            false,
            "",
            false,
            &demo_focus,
            true,
            true,
            true,
            0,
            5,
            "",
            None,
            false,
            CalendarHit::None,
            &text,
        );
        let rem_pw = scale_px(REM_W);
        let rem_ph = scale_px(REM_H);
        let mut rem_buf = vec![0u8; (rem_pw * rem_ph * 4) as usize];
        let demo_alarm = ReminderItem {
            id: 99,
            text: "Team design sync".to_string(),
            done: false,
            time_hm: Some((14, 30)),
            fired: true,
        };
        render_reminder_popup(&mut rem_buf, &demo_alarm, false, 5, ReminderPopupHit::None, &text);
        let h3 = scale_px(848);
        let dock_x3 = (w - cal_dock_pw) / 2;
        let dock_y3 = h3 - cal_dock_ph - scale_px(DOCK_BOTTOM_MARGIN);
        let mut bg3 = make_bg_h(h3);
        let cal_y = (dock_y3 + pill_y_p - cal_ph - scale_px(6)).max(scale_px(10));
        composite(&mut bg3, w, h3, &rem_buf, rem_pw, rem_ph, (w - rem_pw) / 2, scale_px(14));
        composite(&mut bg3, w, h3, &cal_main_buf, cal_pw, cal_ph, scale_px(250), cal_y);
        composite(&mut bg3, w, h3, &cal_fmt_buf, cal_pw, cal_ph, scale_px(670), cal_y);
        composite(&mut bg3, w, h3, &cal_dock_buf, cal_dock_pw, cal_dock_ph, dock_x3, dock_y3);
        let cal_path = if let Some(stem) = path.strip_suffix(".bmp") {
            format!("{stem}_calendar.bmp")
        } else {
            format!("{path}_calendar.bmp")
        };
        write_bmp_h(&cal_path, h3, &bg3);

        // Image 4: v2.2.0 Showcase (Dynamic AI Limit Monitor + Provider Setup + Screen Time Today + Floating OSD!)
        let ai_pw = scale_px(AI_W);
        let ai_ph = scale_px(AI_H);
        let usage_pw = scale_px(USAGE_W);
        let usage_ph = scale_px(USAGE_H);
        let osd_pw = scale_px(OSD_W);
        let osd_ph = scale_px(OSD_H);
        let mut ai_mon_buf = vec![0u8; (ai_pw * ai_ph * 4) as usize];
        let mut ai_setup_buf = vec![0u8; (ai_pw * ai_ph * 4) as usize];
        let mut usage_buf = vec![0u8; (usage_pw * usage_ph * 4) as usize];
        let mut osd_buf = vec![0u8; (osd_pw * osd_ph * 4) as usize];

        let mut demo_ai_cfg = AiMonitorConfig::default();
        demo_ai_cfg.enabled[AiProvider::Codex.idx()] = true;
        demo_ai_cfg.enabled[AiProvider::Antigravity.idx()] = true;
        let demo_ai_auth = [
            AuthStatus::Detected,
            AuthStatus::Detected,
            AuthStatus::Missing,
            AuthStatus::Missing,
        ];
        let demo_ai_quotas = [
            ProviderQuota {
                provider: AiProvider::Codex,
                connected: true,
                loading: false,
                plan_badge: "Plus".to_string(),
                subtitle: String::new(),
                bars: vec![
                    QuotaBar {
                        label: "5h Session".to_string(),
                        rem_pct: Some(94.0),
                        value_text: "94% left".to_string(),
                        reset_text: "Resets in 3h 42m".to_string(),
                        reset_at_unix: Some(aimonitor::now_unix_secs() + 3 * 3600 + 42 * 60),
                        window_secs: Some(5 * 3600),
                        delta_pct: None,
                    },
                    QuotaBar {
                        label: "Weekly".to_string(),
                        rem_pct: Some(69.0),
                        value_text: "69% left".to_string(),
                        reset_text: "Resets in 4d 11h".to_string(),
                        reset_at_unix: Some(aimonitor::now_unix_secs() + 4 * 86400 + 11 * 3600),
                        window_secs: Some(7 * 86_400),
                        delta_pct: Some(-4),
                    },
                ],
                error: None,
                fetched_at: None,
            },
            ProviderQuota {
                provider: AiProvider::Antigravity,
                connected: true,
                loading: false,
                plan_badge: "Antigravity".to_string(),
                subtitle: String::new(),
                bars: vec![
                    QuotaBar {
                        label: "Gemini · 5h".to_string(),
                        rem_pct: Some(82.0),
                        value_text: "82% left".to_string(),
                        reset_text: "Resets in 4h 12m".to_string(),
                        reset_at_unix: Some(aimonitor::now_unix_secs() + 4 * 3600 + 12 * 60),
                        window_secs: Some(5 * 3600),
                        delta_pct: Some(-6),
                    },
                    QuotaBar {
                        label: "Claude & GPT · Weekly".to_string(),
                        rem_pct: Some(12.0),
                        value_text: "12% left".to_string(),
                        reset_text: "Resets in 2d 6h".to_string(),
                        reset_at_unix: Some(aimonitor::now_unix_secs() + 2 * 86400 + 6 * 3600),
                        window_secs: Some(7 * 86_400),
                        delta_pct: None,
                    },
                ],
                error: None,
                fetched_at: None,
            },
            ProviderQuota::empty(AiProvider::Claude),
            ProviderQuota::empty(AiProvider::Grok),
        ];

        let demo_usage: Vec<screentime::AppUsageRow> = items
            .iter()
            .take(4)
            .enumerate()
            .map(|(i, it)| screentime::AppUsageRow {
                key: it.key.clone(),
                label: it.label.clone(),
                launch_path: it.launch_path.clone(),
                secs: match i {
                    0 => 5240,
                    1 => 3420,
                    2 => 1860,
                    _ => 920,
                },
            })
            .collect();
        let total_demo_secs: u32 = demo_usage.iter().map(|r| r.secs).sum();
        render_ai_popup(
            &mut ai_mon_buf,
            AiPage::Monitor,
            &demo_ai_cfg,
            demo_ai_auth,
            [true, true, true, true],
            &demo_ai_quotas,
            0,
            GrokField::None,
            "",
            "",
            AiHit::None,
            &text,
        );
        render_ai_popup(
            &mut ai_setup_buf,
            AiPage::Setup,
            &demo_ai_cfg,
            demo_ai_auth,
            [true, true, false, true],
            &demo_ai_quotas,
            0,
            GrokField::None,
            "",
            "",
            AiHit::None,
            &text,
        );
        render_usage_popup(
            &mut usage_buf,
            total_demo_secs,
            &demo_usage,
            &mut icons,
            UsageHit::None,
            &text,
        );
        let demo_view = MediaPillView {
            drawer: MediaDrawerMode::Closed,
            subtitle_line: Some("Waiting in a car, waiting for a ride in the dark"),
            speed_rate: 1.5,
            speed_max: 3.0,
            speed_dragging: false,
            lyrics_mode: 1,
            auto_pip: true,
            ambient_glow: true,
            click_focus: true,
            always_show: false,
            bridge_connected: true,
            pip_active: false,
            dock_edge: 0,
        };
        let media_pw = scale_px(MEDIA_W);
        let media_ph = scale_px(media_pill_canvas_h(MediaDrawerMode::Closed, true));
        let mut media_exp_buf = vec![0u8; (media_pw * media_ph * 4) as usize];
        let demo_media = MediaSnapshot {
            has_session: true,
            playing: true,
            title: "Midnight City (Live Session)".to_string(),
            artist: "M83 · Spotify".to_string(),
            source_app: "Spotify".to_string(),
            start_ticks: 0,
            duration_ms: 243_000,
            position_ms: 102_000,
            pos_updated_ft: 0,
            art: {
                let mut bgra = vec![0u8; 64 * 36 * 4];
                for y in 0..36 {
                    for x in 0..64 {
                        let fx = x as f32 / 63.0;
                        let fy = y as f32 / 35.0;
                        let dx = fx - 0.5;
                        let dy = fy - 0.55;
                        let sun = (1.0 - ((dx * dx + dy * dy).sqrt() / 0.34)).clamp(0.0, 1.0);
                        let r = (36.0 + 185.0 * fy + 48.0 * sun).clamp(0.0, 255.0) as u8;
                        let g = (24.0 + 54.0 * (1.0 - fy) + 125.0 * sun).clamp(0.0, 255.0) as u8;
                        let b = (118.0 + 120.0 * (1.0 - fy) + 60.0 * fx).clamp(0.0, 255.0) as u8;
                        let i = (y * 64 + x) * 4;
                        bgra[i] = b;
                        bgra[i + 1] = g;
                        bgra[i + 2] = r;
                        bgra[i + 3] = 255;
                    }
                }
                Some(media::MediaArt {
                    w: 64,
                    h: 36,
                    bgra,
                    accent: [192, 92, 255],
                })
            },
        };
        render_media_pill(
            &mut media_exp_buf,
            &demo_media,
            1.0,
            1.3,
            None,
            MediaPillHit::PlayPause,
            &demo_view,
            &text,
        );
        // Render Speed, Side-Docked Edge Capsule, and Settings drawers side-by-side for showcase!
        let mut speed_view = MediaPillView {
            drawer: MediaDrawerMode::Speed,
            ..demo_view
        };
        speed_view.speed_rate = 3.5;
        speed_view.speed_max = 5.0;
        let side_view = MediaPillView {
            drawer: MediaDrawerMode::Closed,
            dock_edge: 1,
            ..demo_view
        };
        let set_view = MediaPillView {
            drawer: MediaDrawerMode::Settings,
            ..demo_view
        };
        let sp_ph = scale_px(media_pill_canvas_h(MediaDrawerMode::Speed, true));
        let sd_ph = scale_px(media_pill_canvas_h(MediaDrawerMode::Closed, true));
        let st_ph = scale_px(media_pill_canvas_h(MediaDrawerMode::Settings, true));
        let mut sp_buf = vec![0u8; (media_pw * sp_ph * 4) as usize];
        let mut sd_buf = vec![0u8; (media_pw * sd_ph * 4) as usize];
        let mut st_buf = vec![0u8; (media_pw * st_ph * 4) as usize];
        render_media_pill(&mut sp_buf, &demo_media, 1.0, 1.3, None, MediaPillHit::SpeedBadge, &speed_view, &text);
        render_media_pill(&mut sd_buf, &demo_media, 0.0, 1.3, None, MediaPillHit::None, &side_view, &text);
        render_media_pill(&mut st_buf, &demo_media, 1.0, 1.3, None, MediaPillHit::SettingsBtn, &set_view, &text);
        let ms_path = if let Some(stem) = path.strip_suffix(".bmp") {
            format!("{stem}_media_settings.bmp")
        } else {
            format!("{path}_media_settings.bmp")
        };
        let gap = scale_px(14);
        let pad = scale_px(16);
        let ms_w = media_pw * 3 + gap * 2 + pad * 2;
        let ms_h = st_ph + pad * 2;
        let mut ms_bg = vec![0u8; (ms_w * ms_h * 4) as usize];
        for y in 0..ms_h {
            for x in 0..ms_w {
                let i = (y * ms_w + x) as usize * 4;
                ms_bg[i] = 32;
                ms_bg[i + 1] = 24;
                ms_bg[i + 2] = 18;
                ms_bg[i + 3] = 255;
            }
        }
        composite(&mut ms_bg, ms_w, ms_h, &sp_buf, media_pw, sp_ph, pad, pad);
        composite(&mut ms_bg, ms_w, ms_h, &sd_buf, media_pw, sd_ph, pad + media_pw + gap, pad);
        composite(&mut ms_bg, ms_w, ms_h, &st_buf, media_pw, st_ph, pad + (media_pw + gap) * 2, pad);
        // Write standalone preview BMP for visual inspection
        {
            let row_bytes = (ms_w * 3) as usize;
            let pad = (4 - (row_bytes % 4)) % 4;
            let img_bytes = (row_bytes + pad) * (ms_h as usize);
            let mut bmp = Vec::with_capacity(54 + img_bytes);
            let file_sz = (54 + img_bytes) as u32;
            bmp.extend_from_slice(b"BM");
            bmp.extend_from_slice(&file_sz.to_le_bytes());
            bmp.extend_from_slice(&0u32.to_le_bytes());
            bmp.extend_from_slice(&54u32.to_le_bytes());
            bmp.extend_from_slice(&40u32.to_le_bytes());
            bmp.extend_from_slice(&ms_w.to_le_bytes());
            bmp.extend_from_slice(&(-ms_h).to_le_bytes());
            bmp.extend_from_slice(&1u16.to_le_bytes());
            bmp.extend_from_slice(&24u16.to_le_bytes());
            bmp.extend_from_slice(&0u32.to_le_bytes());
            bmp.extend_from_slice(&(img_bytes as u32).to_le_bytes());
            bmp.extend_from_slice(&2835i32.to_le_bytes());
            bmp.extend_from_slice(&2835i32.to_le_bytes());
            bmp.extend_from_slice(&0u32.to_le_bytes());
            bmp.extend_from_slice(&0u32.to_le_bytes());
            for y in 0..ms_h {
                for x in 0..ms_w {
                    let i = ((y * ms_w + x) * 4) as usize;
                    bmp.push(ms_bg[i]);
                    bmp.push(ms_bg[i + 1]);
                    bmp.push(ms_bg[i + 2]);
                }
                for _ in 0..pad {
                    bmp.push(0);
                }
            }
            let _ = std::fs::write(&ms_path, bmp);
        }
        render_osd_popup(&mut osd_buf, &OsdKind::NumLock { on: true }, &text);

        let h4 = scale_px(704);
        let dock_y4 = h4 - dock_ph - scale_px(DOCK_BOTTOM_MARGIN);
        let mut bg4 = make_bg_h(h4);
        composite(&mut bg4, w, h4, &ai_mon_buf, ai_pw, ai_ph, scale_px(44), dock_y4 + pill_y_p - ai_ph - scale_px(6));
        composite(&mut bg4, w, h4, &ai_setup_buf, ai_pw, ai_ph, scale_px(460), dock_y4 + pill_y_p - ai_ph - scale_px(6));
        composite(&mut bg4, w, h4, &usage_buf, usage_pw, usage_ph, scale_px(876), dock_y4 + pill_y_p - usage_ph - scale_px(6));
        composite(&mut bg4, w, h4, &media_exp_buf, media_pw, media_ph, (w - media_pw) / 2, scale_px(10));
        composite(&mut bg4, w, h4, &osd_buf, osd_pw, osd_ph, scale_px(912), scale_px(26));
        composite(&mut bg4, w, h4, &dock_buf, dock_pw, dock_ph, dock_x, dock_y4);
        let v2_path = if let Some(stem) = path.strip_suffix(".bmp") {
            format!("{stem}_v2.bmp")
        } else {
            format!("{path}_v2.bmp")
        };
        write_bmp_h(&v2_path, h4, &bg4);
    }
}
