//! Non-destructive Windows 11 taskbar hiding, sub-millisecond WinEvent suppression,
//! and guaranteed safe restoration.
//! Mirrors original AppBar state to `%APPDATA%\lucent-rust\taskbar_state.txt` so even after
//! a power cut or force kill, the next run preserves and restores the true original state cleanly.

use std::cell::Cell;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows_sys::Win32::UI::Shell::{
    SHAppBarMessage, ABM_GETSTATE, ABM_SETSTATE, ABS_ALWAYSONTOP, ABS_AUTOHIDE, APPBARDATA,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, FindWindowExW, FindWindowW, GetClassNameW, GetMessageW, IsWindowVisible,
    KillTimer, PeekMessageW, PostThreadMessageW, SetTimer, ShowWindow, ShowWindowAsync,
    TranslateMessage, EVENT_OBJECT_CREATE, EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED,
    EVENT_SYSTEM_FOREGROUND, MSG, OBJID_WINDOW, PM_NOREMOVE, SW_HIDE, SW_SHOWNA,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_QUIT,
};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TaskbarMode {
    Native = 0,
    AutoHide = 1,
    CompletelyHidden = 2,
}

const SHELL_TRAY_WND: &[u16] = &[
    b'S' as u16,
    b'h' as u16,
    b'e' as u16,
    b'l' as u16,
    b'l' as u16,
    b'_' as u16,
    b'T' as u16,
    b'r' as u16,
    b'a' as u16,
    b'y' as u16,
    b'W' as u16,
    b'n' as u16,
    b'd' as u16,
    0,
];

const SHELL_SECONDARY_TRAY_WND: &[u16] = &[
    b'S' as u16,
    b'h' as u16,
    b'e' as u16,
    b'l' as u16,
    b'l' as u16,
    b'_' as u16,
    b'S' as u16,
    b'e' as u16,
    b'c' as u16,
    b'o' as u16,
    b'n' as u16,
    b'd' as u16,
    b'a' as u16,
    b'r' as u16,
    b'y' as u16,
    b'T' as u16,
    b'r' as u16,
    b'a' as u16,
    b'y' as u16,
    b'W' as u16,
    b'n' as u16,
    b'd' as u16,
    0,
];

static ORIGINAL_STATE: AtomicU32 = AtomicU32::new(u32::MAX);
static CURRENT_MODE: AtomicU32 = AtomicU32::new(0);
static QUITTING: AtomicBool = AtomicBool::new(false);
static RESTORED_FOR_EXIT: AtomicBool = AtomicBool::new(false);
static NEEDS_AUTOHIDE_SYNC: AtomicBool = AtomicBool::new(false);
static CACHED_PRIMARY_TRAY: AtomicIsize = AtomicIsize::new(0);
static WATCHER_STARTED: AtomicBool = AtomicBool::new(false);
static WATCHER_STOP: AtomicBool = AtomicBool::new(false);
static WATCHER_TID: AtomicU32 = AtomicU32::new(0);
static STATE_LOCK: Mutex<()> = Mutex::new(());

thread_local! {
    static RECHECK_TIMER_ID: Cell<usize> = const { Cell::new(0) };
    static RECHECK_TICKS_LEFT: Cell<u8> = const { Cell::new(0) };
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum TrayKind {
    None,
    Primary,
    Secondary,
}

fn state_file() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(|p| PathBuf::from(p).join("lucent-rust").join("taskbar_state.txt"))
}

fn persist_original(state: u32) {
    if let Some(path) = state_file() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, state.to_string());
    }
}

fn read_persisted() -> Option<u32> {
    let path = state_file()?;
    std::fs::read_to_string(path)
        .ok()?
        .trim()
        .parse::<u32>()
        .ok()
        .map(|v| v & (ABS_AUTOHIDE | ABS_ALWAYSONTOP))
}

fn clear_persisted() {
    if let Some(path) = state_file() {
        let _ = std::fs::remove_file(path);
    }
}

fn find_primary_taskbar() -> HWND {
    unsafe { FindWindowW(SHELL_TRAY_WND.as_ptr(), null()) }
}

pub fn find_taskbars() -> Vec<HWND> {
    let mut out = Vec::new();
    unsafe {
        let primary = FindWindowW(SHELL_TRAY_WND.as_ptr(), null());
        if !primary.is_null() {
            out.push(primary);
        }
        let mut after: HWND = null_mut();
        for _ in 0..32 {
            let h = FindWindowExW(null_mut(), after, SHELL_SECONDARY_TRAY_WND.as_ptr(), null());
            if h.is_null() {
                break;
            }
            out.push(h);
            after = h;
        }
    }
    out
}

unsafe fn classify_taskbar(hwnd: HWND) -> TrayKind {
    if hwnd.is_null() {
        return TrayKind::None;
    }
    let mut buf = [0u16; 32];
    let len = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if len <= 0 {
        return TrayKind::None;
    }
    let cls = &buf[..len as usize];
    if cls == &SHELL_TRAY_WND[..SHELL_TRAY_WND.len() - 1] {
        TrayKind::Primary
    } else if cls == &SHELL_SECONDARY_TRAY_WND[..SHELL_SECONDARY_TRAY_WND.len() - 1] {
        TrayKind::Secondary
    } else {
        TrayKind::None
    }
}

unsafe fn appbar_data(primary: HWND) -> APPBARDATA {
    APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: primary,
        uCallbackMessage: 0,
        uEdge: 0,
        rc: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        lParam: 0,
    }
}

fn get_state_for(primary: HWND) -> u32 {
    unsafe {
        let mut abd = appbar_data(primary);
        SHAppBarMessage(ABM_GETSTATE, &mut abd) as u32
    }
}

fn set_state_for(primary: HWND, state: u32) {
    unsafe {
        let mut abd = appbar_data(primary);
        abd.lParam = state as isize;
        SHAppBarMessage(ABM_SETSTATE, &mut abd);
    }
}

fn show_all() {
    for h in find_taskbars() {
        unsafe {
            ShowWindow(h, SW_SHOWNA);
        }
    }
}

fn hide_all_async() {
    for h in find_taskbars() {
        unsafe {
            ShowWindowAsync(h, SW_HIDE);
        }
    }
}

fn capture_original_for(primary: HWND) -> u32 {
    let mut orig = ORIGINAL_STATE.load(Ordering::SeqCst);
    if orig == u32::MAX {
        orig = get_state_for(primary) & (ABS_AUTOHIDE | ABS_ALWAYSONTOP);
        ORIGINAL_STATE.store(orig, Ordering::SeqCst);
    }
    orig
}

fn sync_autohide_for_primary(primary: HWND) {
    let _guard = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if primary.is_null()
        || QUITTING.load(Ordering::SeqCst)
        || CURRENT_MODE.load(Ordering::SeqCst) != 2
    {
        return;
    }
    let orig = capture_original_for(primary);
    persist_original(orig);
    let target = ABS_AUTOHIDE | (orig & ABS_ALWAYSONTOP);
    if (get_state_for(primary) & ABS_AUTOHIDE) != (target & ABS_AUTOHIDE) {
        set_state_for(primary, target);
    }
    CACHED_PRIMARY_TRAY.store(primary as isize, Ordering::SeqCst);
    NEEDS_AUTOHIDE_SYNC.store(false, Ordering::SeqCst);
    if !QUITTING.load(Ordering::SeqCst) && CURRENT_MODE.load(Ordering::SeqCst) == 2 {
        unsafe {
            ShowWindowAsync(primary, SW_HIDE);
        }
    }
}

unsafe fn arm_recheck_burst() {
    RECHECK_TICKS_LEFT.with(|t| t.set(4));
    RECHECK_TIMER_ID.with(|cell| {
        if cell.get() == 0 {
            let id = SetTimer(null_mut(), 0, 80, Some(recheck_timer_proc));
            cell.set(id);
        }
    });
}

unsafe fn stop_recheck_burst() {
    RECHECK_TICKS_LEFT.with(|t| t.set(0));
    RECHECK_TIMER_ID.with(|cell| {
        let id = cell.get();
        if id != 0 {
            KillTimer(null_mut(), id);
            cell.set(0);
        }
    });
}

unsafe extern "system" fn recheck_timer_proc(
    _hwnd: HWND,
    _msg: u32,
    id: usize,
    _time: u32,
) {
    if QUITTING.load(Ordering::SeqCst) || CURRENT_MODE.load(Ordering::SeqCst) != 2 {
        KillTimer(null_mut(), id);
        RECHECK_TIMER_ID.with(|c| c.set(0));
        RECHECK_TICKS_LEFT.with(|t| t.set(0));
        return;
    }

    let primary = find_primary_taskbar();
    if !primary.is_null() {
        let cached = CACHED_PRIMARY_TRAY.load(Ordering::SeqCst);
        if NEEDS_AUTOHIDE_SYNC.load(Ordering::SeqCst) || primary as isize != cached {
            sync_autohide_for_primary(primary);
        }
    }

    for h in find_taskbars() {
        if IsWindowVisible(h) != 0 {
            ShowWindowAsync(h, SW_HIDE);
        }
    }

    let left = RECHECK_TICKS_LEFT.with(|t| {
        let next = t.get().saturating_sub(1);
        t.set(next);
        next
    });
    if left == 0 {
        KillTimer(null_mut(), id);
        RECHECK_TIMER_ID.with(|c| c.set(0));
    }
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _id_event_thread: u32,
    _event_time: u32,
) {
    if QUITTING.load(Ordering::Relaxed) || CURRENT_MODE.load(Ordering::Relaxed) != 2 {
        return;
    }

    if event == EVENT_SYSTEM_FOREGROUND {
        // Low-frequency check on window focus transitions (Start Menu, Win+A, Win+N, UAC, Alt+Tab).
        let primary = find_primary_taskbar();
        let mut saw_visible = false;
        if !primary.is_null() {
            if IsWindowVisible(primary) != 0 {
                ShowWindowAsync(primary, SW_HIDE);
                saw_visible = true;
            }
            let cached = CACHED_PRIMARY_TRAY.load(Ordering::Relaxed);
            if NEEDS_AUTOHIDE_SYNC.load(Ordering::Relaxed) || primary as isize != cached {
                sync_autohide_for_primary(primary);
                saw_visible = true;
            }
        }
        let mut after: HWND = null_mut();
        for _ in 0..32 {
            let h = FindWindowExW(null_mut(), after, SHELL_SECONDARY_TRAY_WND.as_ptr(), null());
            if h.is_null() {
                break;
            }
            if IsWindowVisible(h) != 0 {
                ShowWindowAsync(h, SW_HIDE);
                saw_visible = true;
            }
            after = h;
        }
        if saw_visible {
            arm_recheck_burst();
        }
        return;
    }

    if id_object != OBJID_WINDOW || id_child != 0 || hwnd.is_null() {
        return;
    }

    match classify_taskbar(hwnd) {
        TrayKind::Primary => {
            // Suppress immediately before DWM composites the frame.
            ShowWindowAsync(hwnd, SW_HIDE);
            if event == EVENT_OBJECT_CREATE {
                // Defer ABM_SETSTATE briefly so Explorer finishes WM_CREATE first.
                NEEDS_AUTOHIDE_SYNC.store(true, Ordering::SeqCst);
            } else {
                let cached = CACHED_PRIMARY_TRAY.load(Ordering::Relaxed);
                if NEEDS_AUTOHIDE_SYNC.load(Ordering::Relaxed) || hwnd as isize != cached {
                    sync_autohide_for_primary(hwnd);
                }
            }
            arm_recheck_burst();
        }
        TrayKind::Secondary => {
            ShowWindowAsync(hwnd, SW_HIDE);
            arm_recheck_burst();
        }
        TrayKind::None => {}
    }
}

/// Starts the zero-idle-CPU WinEvent watcher thread that suppresses `Shell_TrayWnd` and
/// `Shell_SecondaryTrayWnd` within <1 ms whenever Windows tries to show or recreate them.
/// Safe to call multiple times (idempotent).
pub fn start_watcher() {
    if QUITTING.load(Ordering::SeqCst) {
        return;
    }
    WATCHER_STOP.store(false, Ordering::SeqCst);
    if WATCHER_STARTED
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }

    let spawned = std::thread::Builder::new()
        .name("lucent-tb-watch".into())
        .spawn(|| unsafe {
            // Force Win32 message queue creation BEFORE publishing WATCHER_TID so
            // PostThreadMessageW(WM_QUIT) from stop_watcher() never hits ERROR_INVALID_THREAD_ID.
            let mut msg: MSG = std::mem::zeroed();
            PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);

            let tid = GetCurrentThreadId();
            WATCHER_TID.store(tid, Ordering::SeqCst);
            if QUITTING.load(Ordering::SeqCst) || WATCHER_STOP.load(Ordering::SeqCst) {
                WATCHER_TID.store(0, Ordering::SeqCst);
                WATCHER_STARTED.store(false, Ordering::SeqCst);
                return;
            }

            let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
            let hooks = [
                SetWinEventHook(
                    EVENT_OBJECT_CREATE,
                    EVENT_OBJECT_CREATE,
                    null_mut(),
                    Some(win_event_proc),
                    0,
                    0,
                    flags,
                ),
                SetWinEventHook(
                    EVENT_OBJECT_SHOW,
                    EVENT_OBJECT_SHOW,
                    null_mut(),
                    Some(win_event_proc),
                    0,
                    0,
                    flags,
                ),
                SetWinEventHook(
                    EVENT_OBJECT_UNCLOAKED,
                    EVENT_OBJECT_UNCLOAKED,
                    null_mut(),
                    Some(win_event_proc),
                    0,
                    0,
                    flags,
                ),
                SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    null_mut(),
                    Some(win_event_proc),
                    0,
                    0,
                    flags,
                ),
            ];

            // Catch anything that appeared between apply() and hook installation.
            if !QUITTING.load(Ordering::SeqCst)
                && !WATCHER_STOP.load(Ordering::SeqCst)
                && CURRENT_MODE.load(Ordering::SeqCst) == 2
            {
                enforce_hidden();
            }

            while !QUITTING.load(Ordering::SeqCst)
                && !WATCHER_STOP.load(Ordering::SeqCst)
                && GetMessageW(&mut msg, null_mut(), 0, 0) > 0
            {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            stop_recheck_burst();
            for h in hooks {
                if !h.is_null() {
                    UnhookWinEvent(h);
                }
            }
            WATCHER_TID.store(0, Ordering::SeqCst);
            WATCHER_STARTED.store(false, Ordering::SeqCst);
        });

    if spawned.is_err() {
        WATCHER_STARTED.store(false, Ordering::SeqCst);
    }
}

/// Signals the WinEvent watcher thread to unhook and exit cleanly without blocking.
pub fn stop_watcher() {
    WATCHER_STOP.store(true, Ordering::SeqCst);
    let tid = WATCHER_TID.load(Ordering::SeqCst);
    if tid != 0 {
        unsafe {
            PostThreadMessageW(tid, WM_QUIT, 0, 0);
        }
    }
}

/// Captures original AppBar state (or loads persisted pre-Lucent state from a prior ungraceful
/// exit) WITHOUT flashing or showing the native taskbar on startup.
pub fn init() {
    if let Some(prev) = read_persisted() {
        ORIGINAL_STATE.store(prev, Ordering::SeqCst);
    } else {
        let primary = find_primary_taskbar();
        if !primary.is_null() {
            let cur = get_state_for(primary) & (ABS_AUTOHIDE | ABS_ALWAYSONTOP);
            ORIGINAL_STATE.store(cur, Ordering::SeqCst);
        }
    }
}

pub fn apply(mode: TaskbarMode) {
    if QUITTING.load(Ordering::SeqCst) && mode != TaskbarMode::Native {
        return;
    }
    match mode {
        TaskbarMode::Native => {
            // Update mode and unhook global WinEvents BEFORE showing taskbars.
            CURRENT_MODE.store(0, Ordering::SeqCst);
            NEEDS_AUTOHIDE_SYNC.store(false, Ordering::SeqCst);
            stop_watcher();
            let _guard = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            show_all();
            let primary = find_primary_taskbar();
            if !primary.is_null() {
                // Explicitly disable Windows auto-hide so "Visible" is genuinely always visible
                // (distinct from "Windows Taskbar: Auto-Hide")!
                let cur = get_state_for(primary);
                let visible_state = (cur & ABS_ALWAYSONTOP) & !ABS_AUTOHIDE;
                if (cur & ABS_AUTOHIDE) != 0 {
                    set_state_for(primary, visible_state);
                }
                ORIGINAL_STATE.store(visible_state, Ordering::SeqCst);
            }
            clear_persisted();
        }
        TaskbarMode::AutoHide => {
            CURRENT_MODE.store(1, Ordering::SeqCst);
            NEEDS_AUTOHIDE_SYNC.store(false, Ordering::SeqCst);
            stop_watcher();
            let _guard = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let primary = find_primary_taskbar();
            if !primary.is_null() {
                let orig = capture_original_for(primary);
                persist_original(orig);
                show_all();
                let target = ABS_AUTOHIDE | (orig & ABS_ALWAYSONTOP);
                if (get_state_for(primary) & ABS_AUTOHIDE) != (target & ABS_AUTOHIDE) {
                    set_state_for(primary, target);
                }
            } else {
                show_all();
            }
        }
        TaskbarMode::CompletelyHidden => {
            CURRENT_MODE.store(2, Ordering::SeqCst);
            start_watcher();
            let primary = find_primary_taskbar();
            if !primary.is_null() {
                // Hide visually BEFORE ABM_SETSTATE so Explorer never flashes or animates the bar.
                hide_all_async();
                sync_autohide_for_primary(primary);
                hide_all_async();
            } else {
                // Explorer has not created Shell_TrayWnd yet (zero-delay logon); watcher handles it.
                NEEDS_AUTOHIDE_SYNC.store(true, Ordering::SeqCst);
            }
        }
    }
}

pub fn current_mode() -> TaskbarMode {
    match CURRENT_MODE.load(Ordering::SeqCst) {
        1 => TaskbarMode::AutoHide,
        2 => TaskbarMode::CompletelyHidden,
        _ => TaskbarMode::Native,
    }
}

/// Handles Windows' `TaskbarCreated` broadcast (Explorer restart or delayed logon shell start).
#[allow(dead_code)]
pub fn on_taskbar_created() {
    if QUITTING.load(Ordering::SeqCst) {
        return;
    }
    match current_mode() {
        TaskbarMode::CompletelyHidden => {
            NEEDS_AUTOHIDE_SYNC.store(true, Ordering::SeqCst);
            hide_all_async();
            let primary = find_primary_taskbar();
            if !primary.is_null() {
                sync_autohide_for_primary(primary);
                hide_all_async();
            }
        }
        TaskbarMode::AutoHide => {
            let _guard = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            if QUITTING.load(Ordering::SeqCst) || current_mode() != TaskbarMode::AutoHide {
                return;
            }
            let primary = find_primary_taskbar();
            if !primary.is_null() {
                let orig = capture_original_for(primary);
                persist_original(orig);
                let target = ABS_AUTOHIDE | (orig & ABS_ALWAYSONTOP);
                if (get_state_for(primary) & ABS_AUTOHIDE) != (target & ABS_AUTOHIDE) {
                    set_state_for(primary, target);
                }
            }
        }
        TaskbarMode::Native => {}
    }
}

/// 1 Hz fallback behind the event-driven WinEvent watcher.
pub fn enforce_hidden() {
    if QUITTING.load(Ordering::SeqCst) || CURRENT_MODE.load(Ordering::SeqCst) != 2 {
        return;
    }
    let primary = find_primary_taskbar();
    if !primary.is_null() {
        let cached = CACHED_PRIMARY_TRAY.load(Ordering::SeqCst);
        if NEEDS_AUTOHIDE_SYNC.load(Ordering::SeqCst) || primary as isize != cached {
            sync_autohide_for_primary(primary);
        }
    }
    for h in find_taskbars() {
        unsafe {
            if IsWindowVisible(h) != 0 {
                ShowWindowAsync(h, SW_HIDE);
            }
        }
    }
}

/// Restores the native Windows taskbar cleanly. Safe to call repeatedly.
pub fn restore() {
    CURRENT_MODE.store(0, Ordering::SeqCst);
    NEEDS_AUTOHIDE_SYNC.store(false, Ordering::SeqCst);
    let _guard = STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    show_all();
    let mut orig = ORIGINAL_STATE.load(Ordering::SeqCst);
    if orig == u32::MAX {
        if let Some(prev) = read_persisted() {
            orig = prev;
        }
    }
    if orig != u32::MAX {
        let primary = find_primary_taskbar();
        if !primary.is_null() {
            if (get_state_for(primary) & ABS_AUTOHIDE) != (orig & ABS_AUTOHIDE) {
                set_state_for(primary, orig);
            }
            ORIGINAL_STATE.store(u32::MAX, Ordering::SeqCst);
            clear_persisted();
        }
        // If Shell_TrayWnd is temporarily null (e.g. Explorer restarting), keep taskbar_state.txt intact
        // so the next run or recovery still knows the true pre-Lucent state!
    } else {
        clear_persisted();
    }
}

/// Latched restore on app exit / shutdown / panic.
pub fn restore_for_exit() {
    QUITTING.store(true, Ordering::SeqCst);
    CURRENT_MODE.store(0, Ordering::SeqCst);
    stop_watcher();
    if !RESTORED_FOR_EXIT.swap(true, Ordering::SeqCst) {
        restore();
    }
}
