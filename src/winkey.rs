//! Lightweight global keyboard hook on its own thread:
//! 1) Lone Windows key press & release toggles our native Liquid-Glass App Launcher,
//!    while preserving every Win+<key> chord (Win+E, Win+D, Win+V, Win+Shift+S, Win+Arrows...).
//! 2) Ctrl + Alt + Shift + R immediately restores the native Windows taskbar as an emergency escape.

use std::ptr::null;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_KEYUP, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PostMessageW, PostThreadMessageW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, HC_ACTION, KBDLLHOOKSTRUCT,
    LLKHF_INJECTED, MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_QUIT, WM_SYSKEYDOWN,
};

// Default FALSE so pressing the Windows key opens the original Windows 11 Start Menu natively!
// Can be toggled on from the dock's right-click menu if custom Quick Search is desired.
static ENABLED: AtomicBool = AtomicBool::new(false);
static NOTIFY_HWND: AtomicIsize = AtomicIsize::new(0);
static NOTIFY_TOGGLE_MSG: AtomicU32 = AtomicU32::new(0);
static NOTIFY_RESTORE_MSG: AtomicU32 = AtomicU32::new(0);
static NOTIFY_OSD_MSG: AtomicU32 = AtomicU32::new(0);
static OSD_PENDING: AtomicU32 = AtomicU32::new(0);
static HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);
static WIN_DOWN: AtomicU32 = AtomicU32::new(0);
static WIN_CHORD: AtomicBool = AtomicBool::new(false);

const VK_R: u32 = 0x52;
const VK_CAPITAL_U32: u32 = 0x14;
const VK_NUMLOCK_U32: u32 = 0x90;
const VK_VOLUME_MUTE_U32: u32 = 0xAD;
const VK_VOLUME_DOWN_U32: u32 = 0xAE;
const VK_VOLUME_UP_U32: u32 = 0xAF;

/// Atomically drains the latest coalesced OSD hotkey event `(vk, lock_on)`.
/// Rapid Caps Lock / Num Lock / Volume presses collapse into a single UI update with zero lag!
pub fn take_pending_osd() -> Option<(u32, bool)> {
    let packed = OSD_PENDING.swap(0, Ordering::SeqCst);
    if packed == 0 {
        None
    } else {
        Some((packed >> 2, (packed & 3) == 2))
    }
}

pub fn set_winkey_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
    if !on {
        WIN_DOWN.store(0, Ordering::Relaxed);
        WIN_CHORD.store(false, Ordering::Relaxed);
    }
}

pub fn is_winkey_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Starts the low-level keyboard hook thread cleanly.
pub fn start(
    notify_hwnd: HWND,
    toggle_launcher_msg: u32,
    emergency_restore_msg: u32,
    osd_hotkey_msg: u32,
) {
    NOTIFY_HWND.store(notify_hwnd as isize, Ordering::SeqCst);
    NOTIFY_TOGGLE_MSG.store(toggle_launcher_msg, Ordering::SeqCst);
    NOTIFY_RESTORE_MSG.store(emergency_restore_msg, Ordering::SeqCst);
    NOTIFY_OSD_MSG.store(osd_hotkey_msg, Ordering::SeqCst);

    let _ = std::thread::Builder::new()
        .name("lucent-winkey".into())
        .spawn(|| unsafe {
            HOOK_THREAD_ID.store(GetCurrentThreadId(), Ordering::SeqCst);
            let hinst = GetModuleHandleW(null());
            let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(kb_proc), hinst, 0);
            if hook.is_null() {
                HOOK_THREAD_ID.store(0, Ordering::SeqCst);
                return;
            }
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            UnhookWindowsHookEx(hook);
            HOOK_THREAD_ID.store(0, Ordering::SeqCst);
        });
}

/// Cleanly stops the keyboard hook thread and unhooks `WH_KEYBOARD_LL`.
pub fn stop() {
    let tid = HOOK_THREAD_ID.swap(0, Ordering::SeqCst);
    if tid != 0 {
        unsafe {
            PostThreadMessageW(tid, WM_QUIT, 0, 0);
        }
    }
}

/// Sends a single virtual-key tap (down + up) using Win32 SendInput.
pub fn trigger_start_menu() {
    unsafe {
        let inputs = [
            make_key_input(VK_LWIN, false),
            make_key_input(VK_LWIN, true),
        ];
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        );
    }
}

/// Sends a `Win + <letter>` chord cleanly (e.g. Win+A Quick Settings, Win+N Calendar, Win+D Desktop).
fn trigger_win_chord(vk_key: u16) {
    unsafe {
        let inputs = [
            make_key_input(VK_LWIN, false),
            make_key_input(vk_key, false),
            make_key_input(vk_key, true),
            make_key_input(VK_LWIN, true),
        ];
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        );
    }
}

/// Opens Windows 11 native Notification Center & Calendar flyout.
pub fn trigger_calendar() {
    trigger_win_chord(0x4E); // Win + N
}

/// Toggles Show Desktop (minimizes all open windows / restores them), identical to Windows far-right edge.
pub fn trigger_show_desktop() {
    trigger_win_chord(0x44); // Win + D
}

/// Opens Windows 11 native Cast flyout (`Win + K`).
pub fn trigger_cast() {
    trigger_win_chord(0x4B); // Win + K
}

/// Opens Windows 11 native Project display flyout (`Win + P`).
pub fn trigger_project() {
    trigger_win_chord(0x50); // Win + P
}

/// Toggles Windows 11 Live Captions natively (`Win + Ctrl + L`).
pub fn trigger_live_captions() {
    unsafe {
        let inputs = [
            make_key_input(VK_LWIN, false),
            make_key_input(VK_CONTROL, false),
            make_key_input(0x4C, false), // L
            make_key_input(0x4C, true),
            make_key_input(VK_CONTROL, true),
            make_key_input(VK_LWIN, true),
        ];
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        );
    }
}

fn make_key_input(vk: u16, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if key_up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0x4C55_4352,
            },
        },
    }
}

unsafe fn inject_key(vk: u16, key_up: bool) {
    let input = make_key_input(vk, key_up);
    SendInput(1, &input, std::mem::size_of::<INPUT>() as i32);
}

unsafe extern "system" fn kb_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let info = &*(lparam as *const KBDLLHOOKSTRUCT);
        if (info.flags & LLKHF_INJECTED) != 0 {
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }

        let pressed = matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        let vk = info.vkCode;

        // Instant coalesced OSD trigger for Caps Lock, Num Lock, and hardware Volume/Mute keys.
        // Never blocks the keystroke and collapses rapid presses into one atomic slot (zero queue lag!).
        if pressed {
            let packed_osd = if vk == VK_CAPITAL_U32 || vk == VK_NUMLOCK_U32 {
                // Ignore keyboard auto-repeat while held (bit 15 is still 0 on the initial press!)
                let is_repeat = (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0;
                if !is_repeat {
                    // WH_KEYBOARD_LL runs right before Windows flips the toggle bit,
                    // so inverting the current toggle bit gives the exact post-press state with 0ms race!
                    let new_on = (GetKeyState(vk as i32) & 1) == 0;
                    (vk << 2) | if new_on { 2 } else { 1 }
                } else {
                    0
                }
            } else if matches!(
                vk,
                VK_VOLUME_MUTE_U32 | VK_VOLUME_DOWN_U32 | VK_VOLUME_UP_U32
            ) {
                (vk << 2) | 1
            } else {
                0
            };
            if packed_osd != 0 && OSD_PENDING.swap(packed_osd, Ordering::SeqCst) == 0 {
                let h = NOTIFY_HWND.load(Ordering::Relaxed) as HWND;
                let msg = NOTIFY_OSD_MSG.load(Ordering::Relaxed);
                if !h.is_null() && msg != 0 {
                    PostMessageW(h, msg, 0, 0);
                }
            }
        }

        // Emergency escape: Ctrl + Alt + Shift + R restores the native Windows taskbar immediately!
        if pressed && vk == VK_R {
            let ctrl = (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0;
            let alt = (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0;
            let shift = (GetAsyncKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0;
            if ctrl && alt && shift {
                let h = NOTIFY_HWND.load(Ordering::Relaxed) as HWND;
                let msg = NOTIFY_RESTORE_MSG.load(Ordering::Relaxed);
                if !h.is_null() && msg != 0 {
                    PostMessageW(h, msg, 0, 0);
                }
                return 1;
            }
        }

        let is_win = vk == VK_LWIN as u32 || vk == VK_RWIN as u32;
        let mut down = WIN_DOWN.load(Ordering::Relaxed);
        let mut chord = WIN_CHORD.load(Ordering::Relaxed);

        // Recover cleanly if Win key-up was lost on a secure desktop (e.g., Win+L lock or UAC).
        if down != 0 && (!is_win || (pressed && down != vk)) {
            if (GetAsyncKeyState(down as i32) as u16 & 0x8000) == 0 {
                WIN_DOWN.store(0, Ordering::Relaxed);
                WIN_CHORD.store(false, Ordering::Relaxed);
                down = 0;
                chord = false;
            }
        }

        if is_win && pressed && down == 0 {
            if ENABLED.load(Ordering::Relaxed) {
                WIN_DOWN.store(vk, Ordering::Relaxed);
                WIN_CHORD.store(false, Ordering::Relaxed);
                return 1; // Hold back until we know whether it's a lone press or a Win+Key shortcut!
            }
            return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
        }

        if is_win && down == vk {
            if pressed {
                return if !chord {
                    1
                } else {
                    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
                };
            } else {
                WIN_DOWN.store(0, Ordering::Relaxed);
                WIN_CHORD.store(false, Ordering::Relaxed);
                if !chord {
                    // Lone Win key press & release -> toggle our Liquid-Glass App Launcher!
                    let h = NOTIFY_HWND.load(Ordering::Relaxed) as HWND;
                    let msg = NOTIFY_TOGGLE_MSG.load(Ordering::Relaxed);
                    if !h.is_null() && msg != 0 {
                        PostMessageW(h, msg, 0, 0);
                    }
                    return 1;
                }
                return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
            }
        }

        // Another key pressed while Win is held -> replay held Win press immediately so Win+E, Win+V, Win+Shift+S work!
        if pressed && down != 0 && !chord {
            WIN_CHORD.store(true, Ordering::Relaxed);
            inject_key(down as u16, false);
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}
