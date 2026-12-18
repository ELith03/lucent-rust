use std::ptr::null_mut;
use std::sync::mpsc;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, GetStockObject, MonitorFromWindow, COLOR_WINDOW, DEFAULT_GUI_FONT,
    MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::wide;

const SET_PROGRESS: u32 = WM_APP + 1;
const END_PROGRESS: u32 = WM_APP + 2;

pub(crate) struct Progress(usize);

impl Progress {
    pub(crate) fn open(dock: HWND, percent: usize) -> Self {
        let monitor = unsafe { MonitorFromWindow(dock, MONITOR_DEFAULTTOPRIMARY) } as usize;
        let dpi = unsafe {
            let dpi = GetDpiForWindow(dock);
            if dpi == 0 {
                GetDpiForSystem()
            } else {
                dpi
            }
        };
        let (ready, window) = mpsc::sync_channel(0);
        std::thread::spawn(move || unsafe {
            let hwnd = create_window(monitor, dpi, percent);
            if ready.send(hwnd as usize).is_err() || hwnd.is_null() {
                if !hwnd.is_null() {
                    DestroyWindow(hwnd);
                }
                return;
            }
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });
        Self(window.recv().unwrap_or(0))
    }

    pub(crate) fn set(&self, percent: usize) {
        if self.0 != 0 {
            unsafe { PostMessageW(self.0 as HWND, SET_PROGRESS, percent, 0) };
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        if self.0 != 0 {
            // Close synchronously so this window never overlaps the completion dialog.
            unsafe { SendMessageW(self.0 as HWND, END_PROGRESS, 0, 0) };
        }
    }
}

unsafe fn create_window(monitor: usize, dpi: u32, percent: usize) -> HWND {
    let instance = GetModuleHandleW(std::ptr::null());
    let class_name = wide("LucentRustUpdateProgress");
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        lpszClassName: class_name.as_ptr(),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hbrBackground: (COLOR_WINDOW + 1) as _,
        ..std::mem::zeroed()
    };
    RegisterClassW(&class);

    let mut info: MONITORINFO = std::mem::zeroed();
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(monitor as _, &mut info) == 0 {
        info.rcWork.right = GetSystemMetrics(SM_CXSCREEN);
        info.rcWork.bottom = GetSystemMetrics(SM_CYSCREEN);
    }
    let scale = |value: i32| value * dpi as i32 / 96;
    let style = WS_CAPTION | WS_POPUP;
    let ex_style = WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
    let mut bounds = RECT {
        left: 0,
        top: 0,
        right: scale(300),
        bottom: scale(108),
    };
    AdjustWindowRectExForDpi(&mut bounds, style, 0, ex_style, dpi);
    let width = bounds.right - bounds.left;
    let height = bounds.bottom - bounds.top;
    let hwnd = CreateWindowExW(
        ex_style,
        class_name.as_ptr(),
        wide("Lucent Rust").as_ptr(),
        style,
        info.rcWork.left + (info.rcWork.right - info.rcWork.left - width) / 2,
        info.rcWork.top + (info.rcWork.bottom - info.rcWork.top - height) / 2,
        width,
        height,
        null_mut(),
        null_mut(),
        instance,
        std::ptr::null(),
    );
    if hwnd.is_null() {
        return hwnd;
    }
    let font = GetStockObject(DEFAULT_GUI_FONT) as usize;
    let percent_text = format!("{percent}%");
    for (id, top, label) in [
        (1, 26, "Installing update…"),
        (2, 60, percent_text.as_str()),
    ] {
        let text = CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            wide(label).as_ptr(),
            WS_CHILD | WS_VISIBLE | 0x0001, // SS_CENTER
            0,
            scale(top),
            scale(300),
            scale(24),
            hwnd,
            id as _,
            instance,
            std::ptr::null(),
        );
        SendMessageW(text, WM_SETFONT, font, 1);
    }
    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    hwnd
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        SET_PROGRESS => {
            SetDlgItemTextW(hwnd, 2, wide(&format!("{w}%")).as_ptr());
            0
        }
        END_PROGRESS => {
            DestroyWindow(hwnd);
            0
        }
        WM_CLOSE => 0,
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}
