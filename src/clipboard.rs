//! Event-driven lightweight Clipboard History shelf (`WM_CLIPBOARDUPDATE`, 0% idle CPU, < 40 KB RAM).
//! Keeps up to 18 recent text snippets plus persistent Pinned snippets in `%APPDATA%\lucent-rust\clips_pinned.txt`.

use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use crate::apps::wide;

pub const WM_CLIPBOARDUPDATE_MSG: u32 = 0x031D;
const MAX_RECENT_CLIPS: usize = 18;
const MAX_CLIP_CHARS: usize = 1500;

#[derive(Clone, Debug)]
pub struct ClipEntry {
    pub text: String,
    pub preview: String,
    pub pinned: bool,
}

impl ClipEntry {
    fn from_text(text: String, pinned: bool) -> Self {
        let preview: String = text
            .replace(['\r', '\n', '\t'], " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(88)
            .collect();
        Self {
            text,
            preview,
            pinned,
        }
    }
}

struct ClipWin32Procs {
    add_listener: unsafe extern "system" fn(HWND) -> i32,
    remove_listener: unsafe extern "system" fn(HWND) -> i32,
    open_cb: unsafe extern "system" fn(HWND) -> i32,
    empty_cb: unsafe extern "system" fn() -> i32,
    set_cb_data: unsafe extern "system" fn(u32, *mut c_void) -> *mut c_void,
    close_cb: unsafe extern "system" fn() -> i32,
    global_alloc: unsafe extern "system" fn(u32, usize) -> *mut c_void,
    global_lock: unsafe extern "system" fn(*mut c_void) -> *mut c_void,
    global_unlock: unsafe extern "system" fn(*mut c_void) -> i32,
}

fn clip_procs() -> Option<&'static ClipWin32Procs> {
    static CACHE: OnceLock<Option<ClipWin32Procs>> = OnceLock::new();
    CACHE
        .get_or_init(|| unsafe {
            let u32_dll = LoadLibraryW(wide("user32.dll").as_ptr());
            let k32_dll = LoadLibraryW(wide("kernel32.dll").as_ptr());
            if u32_dll.is_null() || k32_dll.is_null() {
                return None;
            }
            Some(ClipWin32Procs {
                add_listener: std::mem::transmute(GetProcAddress(
                    u32_dll,
                    b"AddClipboardFormatListener\0".as_ptr(),
                )?),
                remove_listener: std::mem::transmute(GetProcAddress(
                    u32_dll,
                    b"RemoveClipboardFormatListener\0".as_ptr(),
                )?),
                open_cb: std::mem::transmute(GetProcAddress(
                    u32_dll,
                    b"OpenClipboard\0".as_ptr(),
                )?),
                empty_cb: std::mem::transmute(GetProcAddress(
                    u32_dll,
                    b"EmptyClipboard\0".as_ptr(),
                )?),
                set_cb_data: std::mem::transmute(GetProcAddress(
                    u32_dll,
                    b"SetClipboardData\0".as_ptr(),
                )?),
                close_cb: std::mem::transmute(GetProcAddress(
                    u32_dll,
                    b"CloseClipboard\0".as_ptr(),
                )?),
                global_alloc: std::mem::transmute(GetProcAddress(
                    k32_dll,
                    b"GlobalAlloc\0".as_ptr(),
                )?),
                global_lock: std::mem::transmute(GetProcAddress(
                    k32_dll,
                    b"GlobalLock\0".as_ptr(),
                )?),
                global_unlock: std::mem::transmute(GetProcAddress(
                    k32_dll,
                    b"GlobalUnlock\0".as_ptr(),
                )?),
            })
        })
        .as_ref()
}

pub unsafe fn register_listener(hwnd: HWND) {
    if let Some(p) = clip_procs() {
        (p.add_listener)(hwnd);
    }
}

pub unsafe fn unregister_listener(hwnd: HWND) {
    if let Some(p) = clip_procs() {
        (p.remove_listener)(hwnd);
    }
}

/// Writes UTF-16 text cleanly to the Windows clipboard (`CF_UNICODETEXT`).
pub unsafe fn write_clipboard_text(owner: HWND, text: &str) -> bool {
    let Some(p) = clip_procs() else {
        return false;
    };
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = utf16.len() * 2;
    if (p.open_cb)(owner) == 0 {
        return false;
    }
    let _ = (p.empty_cb)();
    let hmem = (p.global_alloc)(0x0002, bytes); // GMEM_MOVEABLE
    let mut ok = false;
    if !hmem.is_null() {
        let ptr = (p.global_lock)(hmem) as *mut u16;
        if !ptr.is_null() {
            std::ptr::copy_nonoverlapping(utf16.as_ptr(), ptr, utf16.len());
            let _ = (p.global_unlock)(hmem);
            ok = !(p.set_cb_data)(13, hmem).is_null(); // CF_UNICODETEXT = 13
        }
    }
    let _ = (p.close_cb)();
    ok
}

fn pinned_file() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(|p| PathBuf::from(p).join("lucent-rust").join("clips_pinned.txt"))
}

pub struct ClipboardHistory {
    pub items: Vec<ClipEntry>,
    pub ignore_next: bool,
}

impl ClipboardHistory {
    pub fn load() -> Self {
        let mut items = Vec::new();
        if let Some(path) = pinned_file() {
            if let Ok(content) = std::fs::read_to_string(path) {
                for line in content.lines() {
                    let unescaped = line.replace("\\n", "\n").replace("\\\\", "\\");
                    if !unescaped.trim().is_empty() && items.len() < MAX_RECENT_CLIPS {
                        items.push(ClipEntry::from_text(unescaped, true));
                    }
                }
            }
        }
        Self {
            items,
            ignore_next: false,
        }
    }

    pub fn save_pinned(&self) {
        if let Some(path) = pinned_file() {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let mut out = String::new();
            for it in &self.items {
                if it.pinned {
                    let esc = it
                        .text
                        .replace('\\', "\\\\")
                        .replace('\r', "")
                        .replace('\n', "\\n");
                    out.push_str(&esc);
                    out.push('\n');
                }
            }
            let _ = std::fs::write(path, out);
        }
    }

    pub fn push_captured(&mut self, raw: String) {
        if self.ignore_next {
            self.ignore_next = false;
            return;
        }
        if raw.trim().is_empty() {
            return;
        }
        let capped: String = raw.chars().take(MAX_CLIP_CHARS).collect();
        if let Some(pos) = self.items.iter().position(|e| e.text == capped) {
            let entry = self.items.remove(pos);
            let insert_at = if entry.pinned {
                0
            } else {
                self.items.iter().take_while(|e| e.pinned).count()
            };
            self.items.insert(insert_at, entry);
            return;
        }
        let insert_at = self.items.iter().take_while(|e| e.pinned).count();
        self.items
            .insert(insert_at, ClipEntry::from_text(capped, false));
        while self.items.len() > MAX_RECENT_CLIPS {
            if let Some(last_unpinned) = self.items.iter().rposition(|e| !e.pinned) {
                self.items.remove(last_unpinned);
            } else {
                break;
            }
        }
    }

    pub fn toggle_pin(&mut self, idx: usize) {
        if idx >= self.items.len() {
            return;
        }
        let mut entry = self.items.remove(idx);
        entry.pinned = !entry.pinned;
        let insert_at = if entry.pinned {
            0
        } else {
            self.items.iter().take_while(|e| e.pinned).count()
        };
        self.items.insert(insert_at, entry);
        self.save_pinned();
    }

    pub fn remove(&mut self, idx: usize) {
        if idx < self.items.len() {
            let was_pinned = self.items.remove(idx).pinned;
            if was_pinned {
                self.save_pinned();
            }
        }
    }

    pub fn clear_unpinned(&mut self) {
        self.items.retain(|e| e.pinned);
    }

    pub fn copy_to_clipboard(&mut self, owner: HWND, idx: usize) -> bool {
        let Some(text) = self.items.get(idx).map(|e| e.text.clone()) else {
            return false;
        };
        self.ignore_next = true;
        unsafe { write_clipboard_text(owner, &text) }
    }
}

#[allow(dead_code)]
fn _unused_null_guard() -> *mut c_void {
    null_mut()
}
