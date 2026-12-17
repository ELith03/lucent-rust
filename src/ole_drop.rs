//! Pure-Rust COM `IDropTarget` implementation (`ole32.dll`, zero extra crates) for
//! spring-loaded taskbar drag-and-drop:
//! - Drag any file, folder, image, URL, or text onto a dock app icon and hold (~400ms)
//!   to automatically restore & raise that window (or open the Multi-Window Picker!).
//! - Drag over any row in the Multi-Window Picker and hold (~350ms) to raise that exact window.
//! - Drop `.exe` / `.lnk` shortcuts onto the dock to pin them seamlessly via `CF_HDROP`.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{HWND, MAX_PATH};
use windows_sys::Win32::UI::Shell::{DragQueryFileW, HDROP};

#[link(name = "ole32")]
extern "system" {
    pub fn OleInitialize(pvReserved: *mut c_void) -> i32;
    pub fn OleUninitialize();
    fn RegisterDragDrop(hwnd: HWND, pDropTarget: *mut c_void) -> i32;
    fn RevokeDragDrop(hwnd: HWND) -> i32;
    fn ReleaseStgMedium(pmedium: *mut StgMedium);
}

pub const DROPEFFECT_NONE: u32 = 0;
pub const DROPEFFECT_LINK: u32 = 4;

const S_OK: i32 = 0;
const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;

const CF_HDROP: u16 = 15;
const DVASPECT_CONTENT: u32 = 1;
const TYMED_HGLOBAL: u32 = 1;

const IID_IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_c000_000000000046);
const IID_IDROPTARGET: GUID = GUID::from_u128(0x00000122_0000_0000_c000_000000000046);

#[repr(C)]
struct FormatEtc {
    cf_format: u16,
    ptd: *mut c_void,
    dw_aspect: u32,
    lindex: i32,
    tymed: u32,
}

#[repr(C)]
struct StgMedium {
    tymed: u32,
    hglobal: *mut c_void,
    punk_for_release: *mut c_void,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DropTargetKind {
    Dock,
    WinList,
}

#[derive(Clone, Debug)]
pub enum OleDropEvent {
    Enter {
        screen_x: i32,
        screen_y: i32,
        has_pinnable_files: bool,
    },
    Over {
        screen_x: i32,
        screen_y: i32,
    },
    Leave,
    Drop {
        files: Vec<String>,
    },
}

pub type DropCallback = fn(DropTargetKind, OleDropEvent) -> u32;

#[repr(C)]
struct IDropTargetVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    // On x86-64 Windows ABI, 8-byte `POINTL { x: i32, y: i32 }` is passed by value in a
    // single 64-bit integer register (low 32 bits = x, high 32 bits = y).
    drag_enter: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, u64, *mut u32) -> i32,
    drag_over: unsafe extern "system" fn(*mut c_void, u32, u64, *mut u32) -> i32,
    drag_leave: unsafe extern "system" fn(*mut c_void) -> i32,
    drop: unsafe extern "system" fn(*mut c_void, *mut c_void, u32, u64, *mut u32) -> i32,
}

#[repr(C)]
struct LucentDropTarget {
    vtbl: *const IDropTargetVtbl,
    ref_count: AtomicU32,
    kind: DropTargetKind,
    callback: DropCallback,
}

static DROP_TARGET_VTBL: IDropTargetVtbl = IDropTargetVtbl {
    query_interface: dt_query_interface,
    add_ref: dt_add_ref,
    release: dt_release,
    drag_enter: dt_drag_enter,
    drag_over: dt_drag_over,
    drag_leave: dt_drag_leave,
    drop: dt_drop,
};

#[inline]
fn unpack_pointl(pt: u64) -> (i32, i32) {
    ((pt & 0xFFFF_FFFF) as u32 as i32, ((pt >> 32) & 0xFFFF_FFFF) as u32 as i32)
}

#[inline]
fn guid_eq(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

unsafe fn extract_hdrop_files(data_obj: *mut c_void) -> Vec<String> {
    let mut files = Vec::new();
    if data_obj.is_null() {
        return files;
    }
    let vtbl = *(data_obj as *const *const usize);
    let get_data: unsafe extern "system" fn(*mut c_void, *const FormatEtc, *mut StgMedium) -> i32 =
        std::mem::transmute(*vtbl.add(3));
    let fmt = FormatEtc {
        cf_format: CF_HDROP,
        ptd: null_mut(),
        dw_aspect: DVASPECT_CONTENT,
        lindex: -1,
        tymed: TYMED_HGLOBAL,
    };
    let mut medium: StgMedium = std::mem::zeroed();
    if get_data(data_obj, &fmt, &mut medium) >= 0 {
        if medium.tymed == TYMED_HGLOBAL && !medium.hglobal.is_null() {
            let hdrop = medium.hglobal as HDROP;
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, null_mut(), 0);
            for i in 0..count.min(32) {
                let mut buf = [0u16; MAX_PATH as usize * 2];
                let len = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), buf.len() as u32);
                if len > 0 {
                    files.push(String::from_utf16_lossy(&buf[..len as usize]));
                }
            }
        }
        ReleaseStgMedium(&mut medium);
    }
    files
}

unsafe fn has_pinnable_hdrop(data_obj: *mut c_void) -> bool {
    let files = extract_hdrop_files(data_obj);
    !files.is_empty()
        && files.iter().all(|p| {
            let low = p.to_ascii_lowercase();
            low.ends_with(".exe") || low.ends_with(".lnk")
        })
}

unsafe extern "system" fn dt_query_interface(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> i32 {
    if ppv.is_null() {
        return E_NOINTERFACE;
    }
    if !riid.is_null() {
        let g = &*riid;
        if guid_eq(g, &IID_IUNKNOWN) || guid_eq(g, &IID_IDROPTARGET) {
            *ppv = this;
            dt_add_ref(this);
            return S_OK;
        }
    }
    *ppv = null_mut();
    E_NOINTERFACE
}

unsafe extern "system" fn dt_add_ref(this: *mut c_void) -> u32 {
    let obj = &*(this as *const LucentDropTarget);
    obj.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn dt_release(this: *mut c_void) -> u32 {
    let obj = &*(this as *const LucentDropTarget);
    let prev = obj.ref_count.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        drop(Box::from_raw(this as *mut LucentDropTarget));
        0
    } else {
        prev - 1
    }
}

unsafe extern "system" fn dt_drag_enter(
    this: *mut c_void,
    data_obj: *mut c_void,
    _key_state: u32,
    pt: u64,
    effect: *mut u32,
) -> i32 {
    let obj = &*(this as *const LucentDropTarget);
    let (screen_x, screen_y) = unpack_pointl(pt);
    let has_pinnable_files = if obj.kind == DropTargetKind::Dock {
        has_pinnable_hdrop(data_obj)
    } else {
        false
    };
    let eff = (obj.callback)(
        obj.kind,
        OleDropEvent::Enter {
            screen_x,
            screen_y,
            has_pinnable_files,
        },
    );
    if !effect.is_null() {
        *effect = eff;
    }
    S_OK
}

unsafe extern "system" fn dt_drag_over(
    this: *mut c_void,
    _key_state: u32,
    pt: u64,
    effect: *mut u32,
) -> i32 {
    let obj = &*(this as *const LucentDropTarget);
    let (screen_x, screen_y) = unpack_pointl(pt);
    let eff = (obj.callback)(obj.kind, OleDropEvent::Over { screen_x, screen_y });
    if !effect.is_null() {
        *effect = eff;
    }
    S_OK
}

unsafe extern "system" fn dt_drag_leave(this: *mut c_void) -> i32 {
    let obj = &*(this as *const LucentDropTarget);
    let _ = (obj.callback)(obj.kind, OleDropEvent::Leave);
    S_OK
}

unsafe extern "system" fn dt_drop(
    this: *mut c_void,
    data_obj: *mut c_void,
    _key_state: u32,
    _pt: u64,
    effect: *mut u32,
) -> i32 {
    let obj = &*(this as *const LucentDropTarget);
    let files = if obj.kind == DropTargetKind::Dock {
        extract_hdrop_files(data_obj)
    } else {
        Vec::new()
    };
    let eff = (obj.callback)(obj.kind, OleDropEvent::Drop { files });
    if !effect.is_null() {
        *effect = eff;
    }
    S_OK
}

/// Initializes OLE on the current UI thread (required before `register_drop_target`).
pub fn init_ole() -> bool {
    unsafe {
        let hr = OleInitialize(null_mut());
        hr == 0 || hr == 1
    }
}

/// Uninitializes OLE cleanly on UI thread exit.
pub fn uninit_ole() {
    unsafe {
        OleUninitialize();
    }
}

/// Registers a window as an OLE `IDropTarget`. Returns `true` if registration succeeded.
pub fn register_drop_target(hwnd: HWND, kind: DropTargetKind, callback: DropCallback) -> bool {
    if hwnd.is_null() {
        return false;
    }
    let target = Box::new(LucentDropTarget {
        vtbl: &DROP_TARGET_VTBL,
        ref_count: AtomicU32::new(1),
        kind,
        callback,
    });
    let raw = Box::into_raw(target) as *mut c_void;
    unsafe {
        let hr = RegisterDragDrop(hwnd, raw);
        // Release our initial ref: if RegisterDragDrop succeeded, OLE holds its own AddRef;
        // if it failed, this cleanly frees the Box!
        dt_release(raw);
        let _ = null::<u8>();
        hr >= 0
    }
}

/// Revokes OLE drop-target registration before destroying the window.
pub fn revoke_drop_target(hwnd: HWND) {
    if !hwnd.is_null() {
        unsafe {
            let _ = RevokeDragDrop(hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpacks_pointl_including_negative_multimonitor_coords() {
        let x: i32 = -1280;
        let y: i32 = 1040;
        let packed: u64 = ((y as u32 as u64) << 32) | (x as u32 as u64);
        assert_eq!(unpack_pointl(packed), (-1280, 1040));
    }
}
