//! Running windows enumeration, pinned apps persistence, foolproof 32-bit RGBA icon extraction,
//! and fast Start Menu + Desktop fuzzy app search index.

use std::collections::HashMap;
use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, SetLastError, BOOL, ERROR_ACCESS_DENIED, HWND, LPARAM, MAX_PATH,
    RPC_E_CHANGED_MODE,
};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDIBits, GetObjectW,
    SelectObject, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
};
use windows_sys::Win32::Storage::Packaging::Appx::{
    GetApplicationUserModelId, APPLICATION_USER_MODEL_ID_MAX_LENGTH,
};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_TERMINATE,
};
use windows_sys::Win32::UI::Shell::{
    SHGetFileInfoW, SHGetImageList, SHParseDisplayName, ShellExecuteW, SHFILEINFOW, SHGFI_ICON,
    SHGFI_LARGEICON, SHGFI_SYSICONINDEX, SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_NORMALDISPLAY,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, DrawIconEx, EnumChildWindows, EnumWindows, FindWindowW, GetClassLongPtrW, GetClassNameW,
    GetForegroundWindow, GetWindow, GetWindowLongW, GetWindowTextW, GetWindowThreadProcessId,
    IsIconic, IsWindow, IsWindowVisible, PostMessageW, SendMessageTimeoutW, SetForegroundWindow,
    ShowWindowAsync, SwitchToThisWindow, DI_NORMAL, GCLP_HICON, GWL_EXSTYLE, GWL_STYLE, GW_OWNER,
    HICON, ICON_BIG, ICON_SMALL2, SC_CLOSE, SC_RESTORE, SMTO_ABORTIFHUNG, SW_MINIMIZE, SW_RESTORE,
    SW_SHOWNORMAL, WM_GETICON, WM_SYSCOMMAND, WS_CHILD, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

mod package_identity;
mod taskbar_pins;
mod tray_icons;

pub fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Premultiplied 32-bit BGRA icon bitmap (48x48 native crisp resolution).
#[derive(Clone)]
pub struct IconRgba {
    pub w: i32,
    pub h: i32,
    pub bgra: Vec<u8>,
}

/// One icon slot on the Lucent floating dock.
#[derive(Clone)]
pub struct DockItem {
    pub key: String,       // lowercase exe path, profile key, or UWP window key
    pub label: String,     // friendly display name shown in floating tooltip
    pub launch_path: String,
    pub pinned: bool,
    pub hwnds: Vec<HWND>,
    pub active: bool,
    pub profile_aumid: Option<String>, // distinct Chromium profile AUMID (Chrome/Edge/Brave)
    pub live_hicon: usize,             // live WM_GETICON HICON (e.g. Chrome profile PFP badge!)
}

/// One searchable app entry for the Quick App Search Launcher.
#[derive(Clone)]
pub struct SearchEntry {
    pub name: String,
    pub name_lower: String,
    pub initials: String,
    pub path: String,
    pub subtitle: String,
}

pub struct IconCache {
    // Stores `(icon, tried_with_hwnd, live_hicon, last_used_tick)` with bounded LRU eviction
    // so live profile-badged icons refresh immediately without ever thrashing the whole cache!
    map: HashMap<String, (Option<IconRgba>, bool, usize, u64)>,
    clock: u64,
}

impl IconCache {
    pub fn new() -> Self {
        Self {
            map: HashMap::new(),
            clock: 0,
        }
    }

    pub fn get_or_extract(&mut self, key: &str, path: &str, hwnd: HWND) -> Option<&IconRgba> {
        if let Some(entry) = self.map.get_mut(key) {
            if entry.0.is_some() {
                self.clock = self.clock.wrapping_add(1);
                entry.3 = self.clock;
                return self.map.get(key).and_then(|(opt, _, _, _)| opt.as_ref());
            }
        }
        self.get_or_extract_live(key, path, hwnd, 0)
    }

    pub fn get_or_extract_live(
        &mut self,
        key: &str,
        path: &str,
        hwnd: HWND,
        live_hicon: usize,
    ) -> Option<&IconRgba> {
        let has_hwnd = !hwnd.is_null();
        self.clock = self.clock.wrapping_add(1);
        let now_tick = self.clock;
        let needs_extract = match self.map.get_mut(key) {
            None => true,
            Some((_, _, cached_hi, _)) if *cached_hi != live_hicon => true,
            Some((None, false, _, _)) if has_hwnd => true,
            Some(entry) => {
                entry.3 = now_tick;
                false
            }
        };
        if needs_extract {
            if self.map.len() >= 128 {
                // Evict only the 32 least-recently-used entries instead of clearing all dock icons
                let mut ages: Vec<(u64, String)> = self
                    .map
                    .iter()
                    .map(|(k, v)| (v.3, k.clone()))
                    .collect();
                ages.sort_unstable_by_key(|(t, _)| *t);
                for (_, old_k) in ages.into_iter().take(32) {
                    self.map.remove(&old_k);
                }
            }
            let icon = if live_hicon != 0 {
                unsafe { hicon_to_rgba(live_hicon as HICON, 64) }
                    .or_else(|| extract_best_icon(path, hwnd))
            } else {
                extract_best_icon(path, hwnd)
            };
            self.map
                .insert(key.to_string(), (icon, has_hwnd, live_hicon, now_tick));
        }
        self.map.get(key).and_then(|(opt, _, _, _)| opt.as_ref())
    }
}

/// Converts any Win32 `HICON` to a razor-crisp 48x48 premultiplied BGRA `IconRgba`
/// using the black/white dual-surface alpha recovery technique (handles 100% of modern & legacy icons!).
unsafe fn hicon_to_rgba(hicon: HICON, size: i32) -> Option<IconRgba> {
    if hicon.is_null() {
        return None;
    }
    let dc = CreateCompatibleDC(null_mut());
    if dc.is_null() {
        return None;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size,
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

    let mut bits_b: *mut std::ffi::c_void = null_mut();
    let bmp_b = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits_b, null_mut(), 0);
    let mut bits_w: *mut std::ffi::c_void = null_mut();
    let bmp_w = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits_w, null_mut(), 0);

    if bmp_b.is_null() || bmp_w.is_null() || bits_b.is_null() || bits_w.is_null() {
        if !bmp_b.is_null() {
            DeleteObject(bmp_b as _);
        }
        if !bmp_w.is_null() {
            DeleteObject(bmp_w as _);
        }
        DeleteDC(dc);
        return None;
    }

    let nbytes = (size * size * 4) as usize;
    let slice_b = std::slice::from_raw_parts_mut(bits_b as *mut u8, nbytes);
    let slice_w = std::slice::from_raw_parts_mut(bits_w as *mut u8, nbytes);

    // Draw onto pure black
    slice_b.fill(0);
    let old = SelectObject(dc, bmp_b as _);
    DrawIconEx(dc, 0, 0, hicon, size, size, 0, null_mut(), DI_NORMAL);

    // Draw onto pure white
    slice_w.fill(255);
    SelectObject(dc, bmp_w as _);
    DrawIconEx(dc, 0, 0, hicon, size, size, 0, null_mut(), DI_NORMAL);
    SelectObject(dc, old);
    GdiFlush();

    // Recover exact premultiplied BGRA:
    // On black: C_b = src * a. On white: C_w = src * a + 255 * (1 - a) => a = 255 - (C_w - C_b).
    let mut bgra = vec![0u8; nbytes];
    let mut i = 0;
    while i + 3 < nbytes {
        let ab = 255i32 - (slice_w[i] as i32 - slice_b[i] as i32);
        let ag = 255i32 - (slice_w[i + 1] as i32 - slice_b[i + 1] as i32);
        let ar = 255i32 - (slice_w[i + 2] as i32 - slice_b[i + 2] as i32);
        let a = ((ab + ag + ar) / 3).clamp(0, 255) as u8;
        bgra[i] = slice_b[i].min(a);
        bgra[i + 1] = slice_b[i + 1].min(a);
        bgra[i + 2] = slice_b[i + 2].min(a);
        bgra[i + 3] = a;
        i += 4;
    }

    DeleteObject(bmp_b as _);
    DeleteObject(bmp_w as _);
    DeleteDC(dc);
    Some(IconRgba {
        w: size,
        h: size,
        bgra,
    })
}

/// Extracts the bare executable path from either a plain path or a quoted command line
/// (e.g. `"C:\...\chrome.exe" --profile-directory="Profile 1"` -> `C:\...\chrome.exe`).
fn split_exe_and_args(target: &str) -> (&str, Option<&str>) {
    let trimmed = target.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        if let Some(end_q) = rest.find('"') {
            let exe = &rest[..end_q];
            let args = rest[end_q + 1..].trim();
            return (exe, if args.is_empty() { None } else { Some(args) });
        }
    }
    (trimmed, None)
}

const IID_ISHELL_ITEM_IMAGE_FACTORY: GUID = GUID {
    data1: 0xBCC18B79,
    data2: 0xBA16,
    data3: 0x442F,
    data4: [0x80, 0xC4, 0x8A, 0x59, 0xC3, 0x0C, 0x46, 0x3B],
};

type FnGetProps = extern "system" fn(HWND, *const GUID, *mut *mut c_void) -> i32;
type FnCreateItem = extern "system" fn(*const u16, *mut c_void, *const GUID, *mut *mut c_void) -> i32;
type FnClearPv = extern "system" fn(*mut PropVariant) -> i32;

struct ShellPropProcs {
    get_props: FnGetProps,
    create_item: FnCreateItem,
    clear_pv: FnClearPv,
}

fn shell_prop_procs() -> Option<&'static ShellPropProcs> {
    static CACHE: OnceLock<Option<ShellPropProcs>> = OnceLock::new();
    CACHE
        .get_or_init(|| unsafe {
            let sh32 = wide("shell32.dll");
            let ole32 = wide("ole32.dll");
            let h_sh = LoadLibraryW(sh32.as_ptr());
            let h_ole = LoadLibraryW(ole32.as_ptr());
            if h_sh.is_null() || h_ole.is_null() {
                return None;
            }
            let (Some(p_get), Some(p_create), Some(p_clear)) = (
                GetProcAddress(h_sh, b"SHGetPropertyStoreForWindow\0".as_ptr()),
                GetProcAddress(h_sh, b"SHCreateItemFromParsingName\0".as_ptr()),
                GetProcAddress(h_ole, b"PropVariantClear\0".as_ptr()),
            ) else {
                return None;
            };
            Some(ShellPropProcs {
                get_props: std::mem::transmute(p_get),
                create_item: std::mem::transmute(p_create),
                clear_pv: std::mem::transmute(p_clear),
            })
        })
        .as_ref()
}

/// Reads `PKEY_AppUserModel_ID` from a live window (used for UWP/Store apps).
unsafe fn get_window_aumid(hwnd: HWND) -> Option<String> {
    if hwnd.is_null() || IsWindow(hwnd) == 0 {
        return None;
    }
    let procs = shell_prop_procs()?;
    let mut store: *mut c_void = null_mut();
    if (procs.get_props)(hwnd, &IID_IPROPERTY_STORE, &mut store) < 0 || store.is_null() {
        return None;
    }
    let vtbl = *(store as *const *const usize);
    let get_val: extern "system" fn(*mut c_void, *const PropertyKey, *mut PropVariant) -> i32 =
        std::mem::transmute(*vtbl.add(5));
    let release: extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vtbl.add(2));

    let pk = PropertyKey {
        fmtid: FMTID_APPUSERMODEL,
        pid: 5, // PKEY_AppUserModel_ID
    };
    let mut pv: PropVariant = std::mem::zeroed();
    let hr = get_val(store, &pk, &mut pv);
    let aumid = if hr >= 0 && pv.vt == 31 && !pv.p.is_null() {
        let ptr = pv.p as *const u16;
        let mut len = 0usize;
        while len < 512 && *ptr.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    } else {
        String::new()
    };
    (procs.clear_pv)(&mut pv);
    release(store);
    if aumid.is_empty() {
        None
    } else {
        Some(aumid)
    }
}

/// Extracts the exact 48x48 Windows 11 Store/UWP app icon from a `shell:AppsFolder\<AUMID>` parsing URI.
unsafe fn extract_uwp_icon_from_uri(shell_uri: &str) -> Option<IconRgba> {
    let procs = shell_prop_procs()?;
    let uri = wide(shell_uri);
    let mut factory: *mut c_void = null_mut();
    if (procs.create_item)(uri.as_ptr(), null_mut(), &IID_ISHELL_ITEM_IMAGE_FACTORY, &mut factory) < 0
        || factory.is_null()
    {
        return None;
    }

    let fv = *(factory as *const *const usize);
    // SIZE { cx: 48, cy: 48 } packed as u64 (x64 MSVC passes 8-byte struct by value in a 64-bit register)
    let get_image: extern "system" fn(*mut c_void, u64, u32, *mut HBITMAP) -> i32 =
        std::mem::transmute(*fv.add(3));
    let f_rel: extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*fv.add(2));

    let req_size: i32 = 64;
    let sz_packed: u64 = (req_size as u32 as u64) | ((req_size as u32 as u64) << 32);
    let mut hbmp: HBITMAP = null_mut();
    // SIIGBF_ICONONLY (0x04) | SIIGBF_RESIZETOFIT (0x01); fallback to SIIGBF_RESIZETOFIT (0x01)
    let mut hr_img = get_image(factory, sz_packed, 0x05, &mut hbmp);
    if hr_img < 0 || hbmp.is_null() {
        hr_img = get_image(factory, sz_packed, 0x01, &mut hbmp);
    }
    f_rel(factory);
    if hr_img < 0 || hbmp.is_null() {
        return None;
    }

    // Query actual returned bitmap dimensions instead of assuming 64x64
    let mut bm: BITMAP = std::mem::zeroed();
    let got_bm = GetObjectW(
        hbmp as _,
        std::mem::size_of::<BITMAP>() as i32,
        &mut bm as *mut BITMAP as *mut c_void,
    );
    let bw = if got_bm > 0 && bm.bmWidth > 0 && bm.bmWidth <= 512 {
        bm.bmWidth
    } else {
        req_size
    };
    let bh = if got_bm > 0 && bm.bmHeight > 0 && bm.bmHeight <= 512 {
        bm.bmHeight
    } else {
        req_size
    };

    let dc = CreateCompatibleDC(null_mut());
    if dc.is_null() {
        DeleteObject(hbmp as _);
        return None;
    }
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: bw,
            biHeight: -bh, // top-down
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
    let mut bgra = vec![0u8; (bw as usize) * (bh as usize) * 4];
    let lines = GetDIBits(
        dc,
        hbmp,
        0,
        bh as u32,
        bgra.as_mut_ptr() as *mut c_void,
        &mut bmi,
        DIB_RGB_COLORS,
    );
    DeleteDC(dc);
    DeleteObject(hbmp as _);

    if lines == 0 {
        return None;
    }
    // Check if bitmap carries real alpha; convert straight BGRA -> premultiplied BGRA cleanly
    let has_alpha = bgra.chunks_exact(4).any(|px| px[3] != 0);
    if !has_alpha {
        for px in bgra.chunks_exact_mut(4) {
            px[3] = 255;
        }
    } else {
        for px in bgra.chunks_exact_mut(4) {
            let a = px[3] as u32;
            px[0] = ((px[0] as u32 * a + 127) / 255).min(a) as u8;
            px[1] = ((px[1] as u32 * a + 127) / 255).min(a) as u8;
            px[2] = ((px[2] as u32 * a + 127) / 255).min(a) as u8;
        }
    }
    Some(IconRgba {
        w: bw,
        h: bh,
        bgra,
    })
}

/// Packaged desktop apps can have an app identity even without a window AUMID.
unsafe fn get_process_aumid(hwnd: HWND) -> Option<String> {
    if hwnd.is_null() {
        return None;
    }
    let mut pid = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == 0 {
        return None;
    }
    let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if process.is_null() {
        return None;
    }
    let mut id = [0u16; APPLICATION_USER_MODEL_ID_MAX_LENGTH as usize + 1];
    let mut len = id.len() as u32;
    let result = GetApplicationUserModelId(process, &mut len, id.as_mut_ptr());
    CloseHandle(process);
    if result == 0 && len > 1 {
        Some(String::from_utf16_lossy(&id[..len as usize - 1]))
    } else {
        None
    }
}

pub fn app_shell_path(exe: &str, hwnd: HWND) -> Option<String> {
    let lower = exe.to_ascii_lowercase();
    let hosted = lower.ends_with("\\applicationframehost.exe");
    let package_exe = lower.find("\\windowsapps\\").map(|index| &exe[index + "\\windowsapps\\".len()..]);
    if !hosted && package_exe.is_none() {
        return None;
    }
    let resolve = || {
        let aumid = if hosted {
            unsafe { hosted_app_id(hwnd) }
        } else {
            unsafe { get_process_aumid(hwnd) }
                .or_else(|| package_identity::manifest_app_id(package_exe?))
        }?;
        Some(format!("shell:AppsFolder\\{aumid}"))
    };
    if hwnd.is_null() {
        return resolve();
    }
    PACKAGED_WINDOWS.with(|cache| {
        let cached = cache.borrow().get(&hwnd).filter(|(path, uri)| {
            path == exe && (!hosted || uri.is_some())
        }).map(|(_, uri)| uri.clone());
        if let Some(uri) = cached {
            return uri;
        }
        let uri = resolve();
        cache.borrow_mut().insert(hwnd, (exe.to_string(), uri.clone()));
        uri
    })
}

unsafe fn hosted_app_id(hwnd: HWND) -> Option<String> {
    if hwnd.is_null() {
        return None;
    }
    if let Some(aumid) = get_window_aumid(hwnd) {
        return Some(aumid);
    }
    struct HostedApp {
        host_pid: u32,
        id: Option<String>,
    }
    unsafe extern "system" fn find_app(child: HWND, data: LPARAM) -> BOOL {
        let app = &mut *(data as *mut HostedApp);
        let mut pid = 0;
        GetWindowThreadProcessId(child, &mut pid);
        if pid != 0 && pid != app.host_pid {
            if let Some(id) = get_process_aumid(child) {
                if app.id.as_ref().is_some_and(|previous| !previous.eq_ignore_ascii_case(&id)) {
                    app.id = None;
                    return 0;
                }
                app.id = Some(id);
            }
        }
        1
    }
    let mut app = HostedApp { host_pid: 0, id: None };
    GetWindowThreadProcessId(hwnd, &mut app.host_pid);
    EnumChildWindows(hwnd, Some(find_app), &mut app as *mut HostedApp as LPARAM);
    app.id
}

pub fn shell_display_name(path: &str) -> Option<String> {
    unsafe {
        let hr = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        if hr < 0 && hr != RPC_E_CHANGED_MODE {
            return None;
        }
        let path = wide(path);
        let mut pidl = null_mut();
        let result = if SHParseDisplayName(path.as_ptr(), null_mut(), &mut pidl, 0, null_mut()) >= 0
            && !pidl.is_null()
        {
            let name = taskbar_pins::shell_name(pidl, SIGDN_NORMALDISPLAY);
            CoTaskMemFree(pidl.cast());
            name
        } else {
            None
        };
        if hr >= 0 {
            CoUninitialize();
        }
        result
    }
}

const IID_IIMAGE_LIST: GUID = GUID::from_u128(0x46eb5926_582e_4017_9fdf_e8998daa0950);
const IID_ISHELL_FOLDER: GUID = GUID::from_u128(0x000214e6_0000_0000_c000_000000000046);
const SHIL_EXTRALARGE: i32 = 2; // 48x48 pure system image list (no shortcut arrow overlay!)
const ILD_TRANSPARENT: u32 = 0x0000_0001;

#[link(name = "shell32")]
extern "system" {
    fn SHBindToObject(
        psf: *mut c_void,
        pidl: *const c_void,
        pbc: *mut c_void,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> i32;
    fn ILCombine(pidl1: *const c_void, pidl2: *const c_void) -> *mut c_void;
}

/// Extracts a clean 48x48 shell icon WITHOUT shortcut-arrow overlays via SHGFI_SYSICONINDEX +
/// SHGetImageList(SHIL_EXTRALARGE). Works for `.lnk`, MSI advertised shortcuts (Office), `.exe`,
/// and Control Panel / System Tools!
unsafe fn extract_shell_icon_no_overlay(path: &str) -> Option<IconRgba> {
    let wpath = wide(path);
    let mut shfi: SHFILEINFOW = std::mem::zeroed();
    let res = SHGetFileInfoW(
        wpath.as_ptr(),
        0,
        &mut shfi,
        std::mem::size_of::<SHFILEINFOW>() as u32,
        SHGFI_SYSICONINDEX,
    );
    if res == 0 || shfi.iIcon < 0 {
        return None;
    }
    let mut img_list: *mut c_void = null_mut();
    if SHGetImageList(SHIL_EXTRALARGE, &IID_IIMAGE_LIST, &mut img_list) < 0 || img_list.is_null() {
        return None;
    }
    let vt = *(img_list as *const *const usize);
    // IImageList::GetIcon is at vtable slot 10 (0..2 IUnknown, 3 Add, 4 ReplaceIcon, 5 SetOverlayImage,
    // 6 Replace, 7 AddMasked, 8 Draw, 9 Remove, 10 GetIcon).
    let get_icon: unsafe extern "system" fn(*mut c_void, i32, u32, *mut HICON) -> i32 =
        std::mem::transmute(*vt.add(10));
    let release: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vt.add(2));
    let mut hicon: HICON = null_mut();
    let hr = get_icon(img_list, shfi.iIcon, ILD_TRANSPARENT, &mut hicon);
    release(img_list);
    if hr >= 0 && !hicon.is_null() {
        let icon = hicon_to_rgba(hicon, 64);
        DestroyIcon(hicon);
        return icon;
    }
    None
}

fn resolve_bare_system_exe(exe_only: &str) -> Option<String> {
    if exe_only.contains('\\') || exe_only.contains('/') || !exe_only.to_ascii_lowercase().ends_with(".exe") {
        return None;
    }
    let windir = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
    for cand in [
        format!("{windir}\\System32\\{exe_only}"),
        format!("{windir}\\{exe_only}"),
        format!("{windir}\\System32\\WindowsPowerShell\\v1.0\\{exe_only}"),
    ] {
        if Path::new(&cand).is_file() {
            return Some(cand);
        }
    }
    None
}

pub fn extract_best_icon(path: &str, hwnd: HWND) -> Option<IconRgba> {
    unsafe {
        let (exe_raw, _) = split_exe_and_args(path);
        let resolved_sys = resolve_bare_system_exe(exe_raw);
        let exe_only = resolved_sys.as_deref().unwrap_or(exe_raw);
        let exe_lower = exe_only.to_ascii_lowercase();
        let is_uwp_host = exe_lower.ends_with("applicationframehost.exe");
        let is_shell_uri = exe_lower.starts_with("shell:appsfolder\\");
        let is_packaged_exe = exe_lower.contains("\\windowsapps\\");

        // Prefer the registered app logo over the EXE's generic file icon.
        // This runs on icon cache misses, including the first draw before COM is initialized.
        if is_shell_uri || is_packaged_exe || (is_uwp_host && !hwnd.is_null()) {
            let com_hr = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
            if com_hr >= 0 || com_hr == RPC_E_CHANGED_MODE {
                let icon = if is_shell_uri {
                    extract_uwp_icon_from_uri(exe_only)
                } else {
                    None
                }
                .or_else(|| {
                    let live_exe;
                    let path = if is_shell_uri {
                        live_exe = get_exe_path(hwnd)?;
                        live_exe.as_str()
                    } else {
                        exe_only
                    };
                    let uri = app_shell_path(path, hwnd)?;
                    extract_uwp_icon_from_uri(&uri)
                });
                if com_hr >= 0 {
                    CoUninitialize();
                }
                if icon.is_some() {
                    return icon;
                }
            }
        }

        // 1. Prefer clean 48x48 shell icon WITHOUT shortcut-arrow overlays (crisp for `.lnk`,
        //    Office advertised shortcuts, Control Panel tools, and `.exe`!).
        if !exe_only.is_empty() && !exe_lower.starts_with("ms-") && !is_shell_uri && !is_uwp_host {
            if let Some(icon) = extract_shell_icon_no_overlay(exe_only) {
                return Some(icon);
            }
            let wpath = wide(exe_only);
            let mut shfi: SHFILEINFOW = std::mem::zeroed();
            let res = SHGetFileInfoW(
                wpath.as_ptr(),
                0,
                &mut shfi,
                std::mem::size_of::<SHFILEINFOW>() as u32,
                SHGFI_ICON | SHGFI_LARGEICON,
            );
            if res != 0 && !shfi.hIcon.is_null() {
                let icon = hicon_to_rgba(shfi.hIcon, 64);
                DestroyIcon(shfi.hIcon);
                if icon.is_some() {
                    return icon;
                }
            }
        }

        // 2. Fallback: ask the live window directly for its big icon (great for UWP / custom apps!)
        if !hwnd.is_null() && IsWindow(hwnd) != 0 {
            let mut hicon_raw: usize = 0;
            let _ = SendMessageTimeoutW(
                hwnd,
                WM_GETICON,
                ICON_BIG as usize,
                0,
                SMTO_ABORTIFHUNG,
                80,
                &mut hicon_raw,
            );
            if hicon_raw == 0 {
                let _ = SendMessageTimeoutW(
                    hwnd,
                    WM_GETICON,
                    ICON_SMALL2 as usize,
                    0,
                    SMTO_ABORTIFHUNG,
                    80,
                    &mut hicon_raw,
                );
            }
            if hicon_raw == 0 {
                hicon_raw = GetClassLongPtrW(hwnd, GCLP_HICON) as usize;
            }
            if hicon_raw != 0 {
                return hicon_to_rgba(hicon_raw as HICON, 64);
            }
        }

        None
    }
}

pub fn get_exe_path(hwnd: HWND) -> Option<String> {
    unsafe {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return None;
        }
        let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if proc.is_null() {
            return None;
        }
        let mut buf = [0u16; MAX_PATH as usize * 2];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(proc, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(proc);
        if ok != 0 && len > 0 {
            Some(String::from_utf16_lossy(&buf[..len as usize]))
        } else {
            None
        }
    }
}

pub fn get_window_title(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 256];
        let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if len > 0 {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        }
    }
}

fn friendly_name_from_path(path: &str, fallback_title: &str) -> String {
    let stem = Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let lower = stem.to_ascii_lowercase();
    match lower.as_str() {
        "explorer" => "File Explorer".to_string(),
        "chrome" => "Google Chrome".to_string(),
        "msedge" => "Microsoft Edge".to_string(),
        "code" => "VS Code".to_string(),
        "antigravity" => "Antigravity".to_string(),
        "windowsterminal" | "wt" => "Terminal".to_string(),
        "notepad" => "Notepad".to_string(),
        "mstsc" => "Remote Desktop".to_string(),
        "discord" => "Discord".to_string(),
        "spotify" => "Spotify".to_string(),
        "applicationframehost" => {
            if !fallback_title.is_empty() {
                fallback_title.to_string()
            } else {
                "App".to_string()
            }
        }
        _ => {
            if stem.is_empty() {
                fallback_title.to_string()
            } else {
                let mut chars = stem.chars();
                match chars.next() {
                    Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
                    None => stem.to_string(),
                }
            }
        }
    }
}

unsafe fn taskbar_window_title(hwnd: HWND) -> Option<String> {
    if hwnd.is_null() || IsWindowVisible(hwnd) == 0 {
        return None;
    }
    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
    let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    if (style & WS_CHILD) != 0 || (ex & WS_EX_TOOLWINDOW) != 0 || (ex & WS_EX_NOACTIVATE) != 0 {
        return None;
    }
    let owner = GetWindow(hwnd, GW_OWNER);
    if !owner.is_null() && (ex & WS_EX_APPWINDOW) == 0 {
        return None;
    }

    let mut cloaked: u32 = 0;
    let hr = DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED as u32,
        &mut cloaked as *mut u32 as *mut _,
        std::mem::size_of::<u32>() as u32,
    );
    if hr == 0 && cloaked != 0 {
        return None;
    }

    let mut cls_buf = [0u16; 128];
    let clen = GetClassNameW(hwnd, cls_buf.as_mut_ptr(), cls_buf.len() as i32);
    if clen > 0 {
        let cls = String::from_utf16_lossy(&cls_buf[..clen as usize]);
        const SKIP: &[&str] = &[
            "Progman",
            "WorkerW",
            "Shell_TrayWnd",
            "Shell_SecondaryTrayWnd",
            "Windows.UI.Core.CoreWindow",
            "XamlExplorerHostIslandWindow",
            "LucentDockClass",
            "LucentBackdropClass",
            "LucentLauncherClass",
            "LucentTrayClass",
            "LucentPowerClass",
            "LucentControlClass",
            "LucentWinListClass",
            "LucentPreviewClass",
        ];
        if SKIP.iter().any(|&s| s == cls) {
            return None;
        }
    }

    let title = get_window_title(hwnd);
    if title.trim().is_empty() {
        None
    } else {
        Some(title)
    }
}

fn pinned_file() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("lucent-rust").join("pinned.txt"))
}

const WINDOWS_PINS_IMPORTED: &str = "# Windows taskbar pins imported";

pub fn load_pinned() -> Vec<(String, String)> {
    let mut existing = None;
    if let Some(path) = pinned_file() {
        if let Ok(text) = std::fs::read_to_string(&path) {
            let mut list = Vec::new();
            for line in text.lines() {
                if let Some((label, target)) = line.split_once('|') {
                    let t = target.trim();
                    if !t.is_empty() {
                        list.push((label.trim().to_string(), t.to_string()));
                    }
                }
            }
            let pins_changed = canonicalize_package_pins(&mut list);
            if text.lines().any(|line| line == WINDOWS_PINS_IMPORTED) {
                if pins_changed {
                    save_pinned(&list);
                }
                return list;
            }
            existing = Some(list);
        }
    }

    let windows_pins = taskbar_pins::load();
    let mut pinned = existing.unwrap_or_else(|| {
        if windows_pins.is_empty() {
            default_pins()
        } else {
            Vec::new()
        }
    });
    for pin in windows_pins {
        if let Some(existing) = pinned.iter_mut().find(|existing| taskbar_pins::matches(existing, &pin)) {
            if pin.1.starts_with("shell:AppsFolder\\") {
                existing.1 = pin.1;
            }
        } else {
            pinned.push(pin);
        }
    }
    save_pinned(&pinned);
    pinned
}

fn canonicalize_package_pins(pins: &mut Vec<(String, String)>) -> bool {
    let mut changed = false;
    for (_, target) in pins.iter_mut() {
        if let Some(uri) = packaged_pin_target(target) {
            *target = uri;
            changed = true;
        }
    }
    if changed {
        let mut package_pins = std::collections::HashSet::new();
        pins.retain(|(_, target)| {
            let key = target.to_ascii_lowercase();
            !key.starts_with("shell:appsfolder\\") || package_pins.insert(key)
        });
    }
    changed
}

pub fn packaged_pin_target(target: &str) -> Option<String> {
    // Leave explicit command-line arguments and shortcut behavior intact.
    let (exe, args) = split_exe_and_args(target);
    if args.is_some() {
        return None;
    }
    app_shell_path(exe, null_mut())
}

fn default_pins() -> Vec<(String, String)> {
    // Smart first-run defaults based on what is actually installed on this PC
    let mut defaults: Vec<(String, String)> = Vec::new();
    defaults.push(("File Explorer".into(), "C:\\Windows\\explorer.exe".into()));

    let candidates: &[(&str, &[&str])] = &[
        (
            "Google Chrome",
            &[
                "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
                "C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe",
            ],
        ),
        (
            "Microsoft Edge",
            &["C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe"],
        ),
        ("Notepad", &["C:\\Windows\\System32\\notepad.exe"]),
    ];
    for (name, paths) in candidates {
        for &p in *paths {
            if Path::new(p).exists() {
                defaults.push(((*name).into(), p.into()));
                break;
            }
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let wt = format!("{local}\\Microsoft\\WindowsApps\\wt.exe");
        if Path::new(&wt).exists() {
            defaults.push(("Terminal".into(), wt));
        }
    }
    defaults
}

pub fn save_pinned(pinned: &[(String, String)]) {
    if let Some(path) = pinned_file() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut body = format!("{WINDOWS_PINS_IMPORTED}\n");
        body.extend(pinned
            .iter()
            .map(|(l, p)| format!("{l}|{p}\n")));
        let temp = path.with_extension("tmp");
        if std::fs::write(&temp, body).is_ok() {
            let _ = std::fs::rename(temp, path);
        }
    }
}

// ---------------------------------------------------------------- Multi-Profile Chromium Detection (Chrome / Edge / Brave)

const IID_IPROPERTY_STORE: GUID = GUID {
    data1: 0x886D8EEB,
    data2: 0x8CF2,
    data3: 0x4446,
    data4: [0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99],
};

const FMTID_APPUSERMODEL: GUID = GUID {
    data1: 0x9F4C2855,
    data2: 0x9F79,
    data3: 0x4B39,
    data4: [0xA8, 0xD0, 0xE1, 0xD4, 0x2D, 0xE1, 0xD5, 0xF3],
};

#[repr(C)]
struct PropertyKey {
    fmtid: GUID,
    pid: u32,
}

#[repr(C)]
struct PropVariant {
    vt: u16,
    r1: u16,
    r2: u16,
    r3: u16,
    p: *mut c_void,
    p2: *mut c_void,
}

struct BrowserProfileInfo {
    aumid: String,
    relaunch_cmd: String,
    display_name: String,
    live_hicon: usize,
}

fn is_multiprofile_browser(lower_exe: &str) -> bool {
    lower_exe.ends_with("\\chrome.exe")
        || lower_exe.ends_with("\\msedge.exe")
        || lower_exe.ends_with("\\brave.exe")
}

/// Reads per-profile `AppUserModelID`, `RelaunchCommand`, `RelaunchDisplayNameResource`,
/// and the live profile-badged `HICON` (`WM_GETICON(ICON_BIG)`) from a Chromium browser window.
unsafe fn get_browser_profile_info(hwnd: HWND) -> Option<BrowserProfileInfo> {
    let procs = shell_prop_procs()?;
    let mut store: *mut c_void = null_mut();
    if (procs.get_props)(hwnd, &IID_IPROPERTY_STORE, &mut store) < 0 || store.is_null() {
        return None;
    }

    let vtbl = *(store as *const *const usize);
    let get_val: extern "system" fn(*mut c_void, *const PropertyKey, *mut PropVariant) -> i32 =
        std::mem::transmute(*vtbl.add(5));
    let release: extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vtbl.add(2));

    let read_str = |pid: u32| -> String {
        let pk = PropertyKey {
            fmtid: FMTID_APPUSERMODEL,
            pid,
        };
        let mut pv: PropVariant = std::mem::zeroed();
        let hr = get_val(store, &pk, &mut pv);
        let s = if hr >= 0 && pv.vt == 31 /* VT_LPWSTR */ && !pv.p.is_null() {
            let ptr = pv.p as *const u16;
            let mut len = 0usize;
            while len < 512 && *ptr.add(len) != 0 {
                len += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
        } else {
            String::new()
        };
        (procs.clear_pv)(&mut pv);
        s
    };

    let aumid = read_str(5); // PKEY_AppUserModel_ID
    let relaunch_cmd = read_str(2); // PKEY_AppUserModel_RelaunchCommand
    let display_name = read_str(4); // PKEY_AppUserModel_RelaunchDisplayNameResource
    release(store);

    if aumid.is_empty() {
        return None;
    }

    // Grab the window's live profile-badged HICON (with your Google profile picture!)
    let mut hicon_raw: usize = 0;
    let _ = SendMessageTimeoutW(
        hwnd,
        WM_GETICON,
        ICON_BIG as usize,
        0,
        SMTO_ABORTIFHUNG,
        60,
        &mut hicon_raw,
    );

    Some(BrowserProfileInfo {
        aumid,
        relaunch_cmd,
        display_name,
        live_hicon: hicon_raw,
    })
}

/// Builds the combined ordered dock strip: Pinned apps (matched with their live windows) + unpinned running apps.
pub fn collect_dock_items(pinned: &[(String, String)]) -> Vec<DockItem> {
    let mut live_windows: Vec<(HWND, String)> = Vec::new();
    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if let Some(title) = taskbar_window_title(hwnd) {
            let vec = &mut *(lparam as *mut Vec<(HWND, String)>);
            vec.push((hwnd, title));
        }
        1
    }
    unsafe {
        EnumWindows(
            Some(enum_cb),
            &mut live_windows as *mut Vec<(HWND, String)> as LPARAM,
        );
    }

    let fg = unsafe { GetForegroundWindow() };

    let mut items: Vec<DockItem> = pinned
        .iter()
        .map(|(label, path)| DockItem {
            key: path.to_ascii_lowercase(),
            label: label.clone(),
            launch_path: path.clone(),
            pinned: true,
            hwnds: Vec::new(),
            active: false,
            profile_aumid: None,
            live_hicon: 0,
        })
        .collect();

    // Collect metadata first so default Chrome profile (`Chrome` / `--profile-directory=Default`)
    // deterministically claims the generic pinned Chrome slot before secondary profiles!
    struct WinInfo {
        hwnd: HWND,
        exe: String,
        lower_exe: String,
        title: String,
        profile: Option<BrowserProfileInfo>,
    }

    let mut infos: Vec<WinInfo> = live_windows
        .into_iter()
        .map(|(hwnd, title)| {
            let exe = get_exe_path(hwnd).unwrap_or_default();
            let lower_exe = exe.to_ascii_lowercase();
            let profile = if is_multiprofile_browser(&lower_exe) {
                unsafe { get_browser_profile_info(hwnd) }
            } else {
                None
            };
            WinInfo {
                hwnd,
                exe,
                lower_exe,
                title,
                profile,
            }
        })
        .collect();

    // Sort primary/default browser profile (no dot in AUMID, e.g. "Chrome") before secondary profiles ("Chrome.<hash>")
    infos.sort_by_key(|w| {
        if let Some(ref p) = w.profile {
            let is_default = !p.aumid.contains('.')
                || p.relaunch_cmd
                    .to_ascii_lowercase()
                    .contains("--profile-directory=default");
            if is_default { 0u8 } else { 1u8 }
        } else {
            0u8
        }
    });

    PACKAGED_WINDOWS.with(|cache| {
        cache.borrow_mut().retain(|hwnd, _| unsafe { IsWindow(*hwnd) != 0 });
    });
    for info in infos {
        let hwnd = info.hwnd;
        let exe = info.exe;
        let lower_exe = info.lower_exe;
        let title = info.title;
        let is_uwp_host = lower_exe.ends_with("applicationframehost.exe");

        // Multi-profile Chromium browser (Chrome / Edge / Brave): separate dock icon per profile + live PFP badge!
        if let Some(prof) = info.profile {
            let aumid_lower = prof.aumid.to_ascii_lowercase();
            let profile_key = format!("{lower_exe}#{aumid_lower}");
            let cmd_lower = prof.relaunch_cmd.to_ascii_lowercase();

            // 1. Match an existing slot already assigned to this exact profile AUMID
            let matched_idx = items
                .iter()
                .position(|it| {
                    it.profile_aumid.as_deref() == Some(aumid_lower.as_str())
                        || it.key == profile_key
                        || (!cmd_lower.is_empty() && it.key == cmd_lower)
                })
                // 2. Otherwise, claim an unclaimed generic pinned slot for this browser exe (e.g., pinned Chrome)
                .or_else(|| {
                    items.iter().position(|it| {
                        it.pinned
                            && it.profile_aumid.is_none()
                            && it.hwnds.is_empty()
                            && {
                                let (p_exe, p_args) = split_exe_and_args(&it.launch_path);
                                p_args.is_none()
                                    && Path::new(p_exe).file_name().map(|s| s.to_ascii_lowercase())
                                        == Path::new(&lower_exe).file_name().map(|s| s.to_ascii_lowercase())
                            }
                    })
                });

            if let Some(idx) = matched_idx {
                let existing = &mut items[idx];
                existing.hwnds.push(hwnd);
                if hwnd == fg {
                    existing.active = true;
                }
                if existing.profile_aumid.is_none() {
                    existing.profile_aumid = Some(aumid_lower);
                }
                if prof.live_hicon != 0 && existing.live_hicon == 0 {
                    existing.live_hicon = prof.live_hicon;
                }
                if !prof.display_name.is_empty() && !prof.display_name.starts_with('@') {
                    existing.label = prof.display_name;
                }
            } else {
                let label = if !prof.display_name.is_empty() && !prof.display_name.starts_with('@') {
                    prof.display_name
                } else {
                    friendly_name_from_path(&exe, &title)
                };
                let launch = if !prof.relaunch_cmd.is_empty() {
                    prof.relaunch_cmd
                } else {
                    exe
                };
                items.push(DockItem {
                    key: profile_key,
                    label,
                    launch_path: launch,
                    pinned: false,
                    hwnds: vec![hwnd],
                    active: hwnd == fg,
                    profile_aumid: Some(aumid_lower),
                    live_hicon: prof.live_hicon,
                });
            }
            continue;
        }

        // Standard app grouping: executable path for normal apps, or real shell:AppsFolder\<AUMID> for UWP apps
        // so pinning, relaunching, "+ New Window", and closed-state icons all work natively!
        let shell_path = if is_uwp_host || lower_exe.contains("\\windowsapps\\") {
            app_shell_path(&exe, hwnd)
        } else {
            None
        };
        let has_package_identity = shell_path.is_some();
        let (key, launch_target) = if let Some(shell_uri) = shell_path {
            (shell_uri.to_ascii_lowercase(), shell_uri)
        } else if is_uwp_host || lower_exe.is_empty() {
            (format!("uwp:{}", title.to_ascii_lowercase()), exe.clone())
        } else {
            (lower_exe.clone(), exe.clone())
        };

        // Match against existing pinned or running entry (also match explorer.exe cleanly)
        if let Some(existing) = items.iter_mut().find(|it| {
            it.key == key
                || (!lower_exe.is_empty()
                    && !is_uwp_host
                    && !has_package_identity
                    && it.profile_aumid.is_none()
                    && Path::new(split_exe_and_args(&it.key).0).file_name()
                        .is_some_and(|name| Some(name) == Path::new(&lower_exe).file_name()))
        }) {
            existing.hwnds.push(hwnd);
            if hwnd == fg {
                existing.active = true;
            }
        } else {
            let label = friendly_name_from_path(&exe, &title);
            items.push(DockItem {
                key,
                label,
                launch_path: launch_target,
                pinned: false,
                hwnds: vec![hwnd],
                active: hwnd == fg,
                profile_aumid: None,
                live_hicon: 0,
            });
        }
    }

    // Keep unpinned running apps in a stable slot order (so clicking between apps never swaps their icons!)
    let pinned_len = pinned.len();
    UNPINNED_ORDER.with(|ord| {
        let mut order = ord.borrow_mut();
        // Keep only currently open unpinned apps in our remembered order
        order.retain(|k| items[pinned_len..].iter().any(|it| &it.key == k));
        // Append any newly opened unpinned apps in deterministic alphabetical order
        let mut new_keys: Vec<String> = items[pinned_len..]
            .iter()
            .filter(|it| !order.contains(&it.key))
            .map(|it| it.key.clone())
            .collect();
        new_keys.sort();
        order.extend(new_keys);

        items[pinned_len..].sort_by_key(|it| {
            order
                .iter()
                .position(|k| k == &it.key)
                .unwrap_or(usize::MAX)
        });
    });

    items
}

thread_local! {
    static PACKAGED_WINDOWS: std::cell::RefCell<HashMap<HWND, (String, Option<String>)>> =
        std::cell::RefCell::new(HashMap::new());
    static UNPINNED_ORDER: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Reorders an unpinned running app inside the remembered unpinned order list.
pub fn move_unpinned_order(from_rel: usize, to_rel: usize) {
    UNPINNED_ORDER.with(|ord| {
        let mut order = ord.borrow_mut();
        if from_rel < order.len() && to_rel < order.len() && from_rel != to_rel {
            let key = order.remove(from_rel);
            order.insert(to_rel, key);
        }
    });
}

/// Removes an app key from the remembered unpinned order list (e.g. when dragged into the pinned zone).
pub fn remove_from_unpinned_order(key: &str) {
    UNPINNED_ORDER.with(|ord| {
        ord.borrow_mut().retain(|k| k != key);
    });
}

pub fn launch_path(target: &str) {
    if target.is_empty() {
        return;
    }
    let w_open = wide("open");
    let lower = target.to_ascii_lowercase();
    if lower.ends_with("\\explorer.exe") || lower == "explorer.exe" {
        let w_exp = wide("explorer.exe");
        unsafe {
            ShellExecuteW(
                null_mut(),
                w_open.as_ptr(),
                w_exp.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            );
        }
        return;
    }
    // Task Manager, Store/UWP `shell:` URIs, `ms-` URIs, & bare system commands open directly via ShellExecuteW
    if lower.ends_with("taskmgr.exe")
        || lower.starts_with("ms-")
        || lower.starts_with("shell:")
        || !target.contains('\\')
    {
        let w_target = wide(target);
        unsafe {
            ShellExecuteW(
                null_mut(),
                w_open.as_ptr(),
                w_target.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            );
        }
        return;
    }
    // Quoted command line with arguments (e.g. `"C:\...\chrome.exe" --profile-directory="Profile 1"`)
    let (exe_only, args_opt) = split_exe_and_args(target);
    if let Some(args) = args_opt {
        let w_exe = wide(exe_only);
        let w_args = wide(args);
        unsafe {
            ShellExecuteW(
                null_mut(),
                w_open.as_ptr(),
                w_exe.as_ptr(),
                w_args.as_ptr(),
                null(),
                SW_SHOWNORMAL,
            );
        }
        return;
    }
    // Full-path desktop apps route through explorer.exe so they always stay non-elevated
    let w_exp = wide("explorer.exe");
    let quoted = format!("\"{}\"", exe_only.trim_matches('"'));
    let w_arg = wide(&quoted);
    unsafe {
        ShellExecuteW(
            null_mut(),
            w_open.as_ptr(),
            w_exp.as_ptr(),
            w_arg.as_ptr(),
            null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Launches a command-line shell (`powershell.exe` or `cmd.exe`), optionally elevated via native UAC (`runas`).
/// For PowerShell, prefers the user's Start Menu `Windows PowerShell.lnk` so it opens with Windows 11's
/// modern black console theme instead of legacy conhost's navy-blue `HKCU\Console` override!
pub fn launch_shell(exe: &str, as_admin: bool) {
    let resolved = if exe.eq_ignore_ascii_case("powershell.exe") {
        std::env::var_os("APPDATA")
            .map(|a| {
                PathBuf::from(a)
                    .join("Microsoft\\Windows\\Start Menu\\Programs\\Windows PowerShell\\Windows PowerShell.lnk")
            })
            .filter(|p| p.exists())
            .and_then(|p| p.to_str().map(|s| s.to_string()))
            .unwrap_or_else(|| exe.to_string())
    } else {
        exe.to_string()
    };
    let verb = wide(if as_admin { "runas" } else { "open" });
    let target = wide(&resolved);
    unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        );
    }
}

fn patch_taskmgr_start_page(json: &str, page_id: u8) -> String {
    let key = "\"DefaultStartPage\":";
    if let Some(pos) = json.find(key) {
        let after = pos + key.len();
        let bytes = json.as_bytes();
        let mut end = after;
        while end < bytes.len() && bytes[end].is_ascii_whitespace() {
            end += 1;
        }
        while end < bytes.len() && (bytes[end].is_ascii_digit() || bytes[end] == b'-') {
            end += 1;
        }
        let mut out = String::with_capacity(json.len() + 4);
        out.push_str(&json[..after]);
        out.push_str(&page_id.to_string());
        out.push_str(&json[end..]);
        out
    } else if let Some(brace) = json.find('{') {
        let rest = &json[brace + 1..];
        let is_empty_obj = rest.trim_start().starts_with('}');
        let mut out = String::with_capacity(json.len() + 24);
        out.push_str(&json[..=brace]);
        if is_empty_obj {
            out.push_str(&format!("\"DefaultStartPage\":{page_id}"));
        } else {
            out.push_str(&format!("\"DefaultStartPage\":{page_id},"));
        }
        out.push_str(rest);
        out
    } else {
        json.to_string()
    }
}

/// Launches Windows 11 Task Manager. When `performance_tab == true` (double-click on CPU/RAM)
/// and Task Manager is not already open, sets `DefaultStartPage: 1` (Performance) in Task Manager's
/// `settings.json` before launch so it opens straight to live Performance graphs, then restores
/// `DefaultStartPage: 0` cleanly once Task Manager has initialized.
pub fn launch_task_manager(performance_tab: bool) {
    let cls = wide("TaskManagerWindow");
    let already_open = unsafe { !FindWindowW(cls.as_ptr(), null()).is_null() };
    if !already_open {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let cfg_path = PathBuf::from(local)
                .join("Microsoft\\Windows\\TaskManager\\settings.json");
            if let Ok(orig) = std::fs::read_to_string(&cfg_path) {
                let target_page: u8 = if performance_tab { 1 } else { 0 };
                let patched = patch_taskmgr_start_page(&orig, target_page);
                let _ = std::fs::write(&cfg_path, patched);
                if performance_tab {
                    let restore_path = cfg_path.clone();
                    let _ = std::thread::Builder::new().name("lucent-tm".into()).spawn(move || {
                        std::thread::sleep(std::time::Duration::from_millis(2000));
                        if let Ok(cur) = std::fs::read_to_string(&restore_path) {
                            let restored = patch_taskmgr_start_page(&cur, 0);
                            let _ = std::fs::write(&restore_path, restored);
                        }
                    });
                }
            }
        }
    }
    launch_path("C:\\Windows\\System32\\Taskmgr.exe");
}

unsafe fn restore_and_focus_window(h: HWND, launch_path_str: &str) {
    if IsIconic(h) != 0 {
        SetLastError(0);
        let mut res: usize = 0;
        let ok = SendMessageTimeoutW(
            h,
            WM_SYSCOMMAND,
            SC_RESTORE as usize,
            0,
            SMTO_ABORTIFHUNG,
            120,
            &mut res,
        );
        if ok == 0 {
            // An elevated Task Manager can reject the message from a standard dock.
            if GetLastError() == ERROR_ACCESS_DENIED
                && launch_path_str.to_ascii_lowercase().ends_with("taskmgr.exe")
            {
                launch_path(launch_path_str);
                return;
            }
            if IsIconic(h) != 0 {
                ShowWindowAsync(h, SW_RESTORE);
                SetForegroundWindow(h);
                return;
            }
        }
        // SC_RESTORE already restores the pre-minimize state. A second restore
        // would shrink a window that Windows just restored to maximized.
    }
    SwitchToThisWindow(h, 1);
    SetForegroundWindow(h);
}

/// Restores (if minimized) and raises a window to the foreground during an active OLE drag-and-drop
/// without ever toggling it minimized if it is already active.
pub fn bring_window_for_drop(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    unsafe {
        if IsWindow(hwnd) == 0 {
            return;
        }
        if IsIconic(hwnd) != 0 {
            ShowWindowAsync(hwnd, SW_RESTORE);
        }
        SwitchToThisWindow(hwnd, 1);
        SetForegroundWindow(hwnd);
    }
}

pub fn activate_or_launch(item: &DockItem) {
    let live: Vec<HWND> = item
        .hwnds
        .iter()
        .copied()
        .filter(|&h| unsafe { !h.is_null() && IsWindow(h) != 0 })
        .collect();
    if live.is_empty() {
        launch_path(&item.launch_path);
        return;
    }
    unsafe {
        let fg = GetForegroundWindow();
        if live.len() == 1 {
            let h = live[0];
            if h == fg && IsIconic(h) == 0 {
                ShowWindowAsync(h, SW_MINIMIZE);
            } else {
                restore_and_focus_window(h, &item.launch_path);
            }
        } else {
            // Cycle to next window in group
            let idx = live
                .iter()
                .position(|&h| h == fg)
                .map(|i| (i + 1) % live.len())
                .unwrap_or(0);
            let h = live[idx];
            restore_and_focus_window(h, &item.launch_path);
        }
    }
}

pub fn close_item_windows(item: &DockItem) {
    for &h in &item.hwnds {
        unsafe {
            if IsWindow(h) != 0 {
                PostMessageW(h, WM_SYSCOMMAND, SC_CLOSE as usize, 0);
            }
        }
    }
}

/// One live window belonging to a grouped dock app (for the Multi-Window Picker popup).
#[derive(Clone)]
pub struct WindowEntry {
    pub hwnd: HWND,
    pub title: String,
    pub active: bool,
    pub minimized: bool,
}

/// Collects all live windows for a dock app in a stable order (never shuffles when switching!).
pub fn collect_window_entries(item: &DockItem) -> Vec<WindowEntry> {
    let fg = unsafe { GetForegroundWindow() };
    let mut out: Vec<WindowEntry> = item
        .hwnds
        .iter()
        .copied()
        .filter(|&h| unsafe { !h.is_null() && IsWindow(h) != 0 && IsWindowVisible(h) != 0 })
        .map(|h| {
            let raw_title = get_window_title(h);
            let title = if raw_title.trim().is_empty() {
                item.label.clone()
            } else {
                raw_title
            };
            WindowEntry {
                hwnd: h,
                title,
                active: h == fg,
                minimized: unsafe { IsIconic(h) != 0 },
            }
        })
        .collect();
    // Stable sort by HWND handle value so RDP #1, #2, #3 always stay in the exact same slots!
    out.sort_by_key(|w| w.hwnd as usize);
    out
}

/// Restores & focuses a specific window (or minimizes it if already active and unminimized).
pub fn activate_specific_window(hwnd: HWND, launch_path_str: &str) {
    unsafe {
        if hwnd.is_null() || IsWindow(hwnd) == 0 {
            return;
        }
        let fg = GetForegroundWindow();
        if hwnd == fg && IsIconic(hwnd) == 0 {
            ShowWindowAsync(hwnd, SW_MINIMIZE);
        } else {
            restore_and_focus_window(hwnd, launch_path_str);
        }
    }
}

/// Closes a single specific window cleanly via WM_SYSCOMMAND(SC_CLOSE).
pub fn close_specific_window(hwnd: HWND) {
    unsafe {
        if !hwnd.is_null() && IsWindow(hwnd) != 0 {
            PostMessageW(hwnd, WM_SYSCOMMAND, SC_CLOSE as usize, 0);
        }
    }
}

// ---------------------------------------------------------------- Quick App Search Indexer

fn scan_shortcuts(dir: &Path, depth: usize, folder_hint: &str, out: &mut Vec<SearchEntry>) {
    if depth > 4 || out.len() > 800 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let sub = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(folder_hint);
            scan_shortcuts(&path, depth + 1, sub, out);
        } else if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            let ext_l = ext.to_ascii_lowercase();
            if ext_l == "lnk" || ext_l == "url" {
                let name = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let name_l = name.to_ascii_lowercase();
                if name.is_empty()
                    || name_l.contains("uninstall")
                    || name_l.contains("readme")
                    || name_l.contains("help")
                {
                    continue;
                }
                let initials: String = name_l
                    .split(|c: char| !c.is_alphanumeric())
                    .filter_map(|w| w.chars().next())
                    .collect();
                out.push(SearchEntry {
                    name,
                    name_lower: name_l,
                    initials,
                    path: path.to_string_lossy().to_string(),
                    subtitle: if folder_hint.is_empty() {
                        "App".to_string()
                    } else {
                        folder_hint.to_string()
                    },
                });
            }
        }
    }
}

/// Enumerates installed Windows 11 Store/UWP/Win32 apps from `shell:AppsFolder` via COM so
/// built-in apps like Calculator, Settings, Photos, Snipping Tool, Paint, Notepad, and Store
/// apps always have real high-res icons in Custom Quick Search!
fn scan_apps_folder(out: &mut Vec<SearchEntry>) {
    unsafe {
        let hr_co = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        if hr_co < 0 && hr_co != RPC_E_CHANGED_MODE {
            return;
        }
        let w_apps = wide("shell:AppsFolder");
        let mut root_pidl = null_mut();
        if SHParseDisplayName(w_apps.as_ptr(), null_mut(), &mut root_pidl, 0, null_mut()) >= 0
            && !root_pidl.is_null()
        {
            let mut folder: *mut c_void = null_mut();
            if SHBindToObject(
                null_mut(),
                root_pidl.cast(),
                null_mut(),
                &IID_ISHELL_FOLDER,
                &mut folder,
            ) >= 0
                && !folder.is_null()
            {
                let fv = *(folder as *const *const usize);
                // IShellFolder::EnumObjects is vtable slot 4 (0..2 IUnknown, 3 ParseDisplayName, 4 EnumObjects)
                let enum_objs: unsafe extern "system" fn(
                    *mut c_void,
                    HWND,
                    u32,
                    *mut *mut c_void,
                ) -> i32 = std::mem::transmute(*fv.add(4));
                let f_rel: unsafe extern "system" fn(*mut c_void) -> u32 =
                    std::mem::transmute(*fv.add(2));

                let mut penum: *mut c_void = null_mut();
                // SHCONTF_NONFOLDERS (0x40) | SHCONTF_FOLDERS (0x20)
                if enum_objs(folder, null_mut(), 0x40, &mut penum) == 0 && !penum.is_null() {
                    let ev = *(penum as *const *const usize);
                    // IEnumIDList::Next is vtable slot 3
                    let next_fn: unsafe extern "system" fn(
                        *mut c_void,
                        u32,
                        *mut *mut c_void,
                        *mut u32,
                    ) -> i32 = std::mem::transmute(*ev.add(3));
                    let e_rel: unsafe extern "system" fn(*mut c_void) -> u32 =
                        std::mem::transmute(*ev.add(2));

                    let mut count = 0usize;
                    while count < 450 {
                        let mut child: *mut c_void = null_mut();
                        let mut fetched = 0u32;
                        if next_fn(penum, 1, &mut child, &mut fetched) != 0
                            || fetched == 0
                            || child.is_null()
                        {
                            break;
                        }
                        let full_pidl = ILCombine(root_pidl.cast(), child);
                        CoTaskMemFree(child);
                        if !full_pidl.is_null() {
                            let disp = taskbar_pins::shell_name(full_pidl.cast(), SIGDN_NORMALDISPLAY);
                            let parse = taskbar_pins::shell_name(
                                full_pidl.cast(),
                                SIGDN_DESKTOPABSOLUTEPARSING,
                            );
                            CoTaskMemFree(full_pidl);
                            if let (Some(name), Some(aumid)) = (disp, parse) {
                                let name_t = name.trim();
                                let aumid_t = aumid.trim();
                                let name_l = name_t.to_ascii_lowercase();
                                if !name_t.is_empty()
                                    && !aumid_t.is_empty()
                                    && !name_l.contains("uninstall")
                                {
                                    // Store/UWP apps carry `!` in their AUMID; desktop apps in AppsFolder
                                    // are also valid `shell:AppsFolder\<id>` launch targets with crisp icons!
                                    let target = if aumid_t.to_ascii_lowercase().starts_with("shell:")
                                    {
                                        aumid_t.to_string()
                                    } else {
                                        format!("shell:AppsFolder\\{aumid_t}")
                                    };
                                    let is_uwp = aumid_t.contains('!');
                                    let initials: String = name_l
                                        .split(|c: char| !c.is_alphanumeric())
                                        .filter_map(|w| w.chars().next())
                                        .collect();
                                    out.push(SearchEntry {
                                        name: name_t.to_string(),
                                        name_lower: name_l,
                                        initials,
                                        path: target,
                                        subtitle: if is_uwp {
                                            "App".to_string()
                                        } else {
                                            "Desktop App".to_string()
                                        },
                                    });
                                    count += 1;
                                }
                            }
                        }
                    }
                    e_rel(penum);
                }
                f_rel(folder);
            }
            CoTaskMemFree(root_pidl.cast());
        }
        if hr_co >= 0 {
            CoUninitialize();
        }
    }
}

pub fn build_search_index() -> Vec<SearchEntry> {
    let mut entries = Vec::new();
    let windir = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());

    // 1. Discover ALL installed Windows 11 Store/UWP & AppsFolder apps first (exact crisp icons!)
    scan_apps_folder(&mut entries);

    // 2. Essential built-in Windows apps & system destinations with full resolvable paths / AUMIDs
    let builtins: [(&str, String, &str); 10] = [
        (
            "Settings",
            "shell:AppsFolder\\windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel".to_string(),
            "System",
        ),
        ("File Explorer", format!("{windir}\\explorer.exe"), "System"),
        ("Task Manager", format!("{windir}\\System32\\Taskmgr.exe"), "System"),
        ("Control Panel", format!("{windir}\\System32\\control.exe"), "System"),
        (
            "Calculator",
            "shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".to_string(),
            "System",
        ),
        ("Notepad", format!("{windir}\\System32\\notepad.exe"), "System"),
        ("Command Prompt", format!("{windir}\\System32\\cmd.exe"), "System"),
        (
            "PowerShell",
            format!("{windir}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"),
            "System",
        ),
        ("Paint", format!("{windir}\\System32\\mspaint.exe"), "System"),
        (
            "Snipping Tool",
            "shell:AppsFolder\\Microsoft.ScreenSketch_8wekyb3d8bbwe!App".to_string(),
            "System",
        ),
    ];
    for (name, target, sub) in builtins {
        let lower = name.to_ascii_lowercase();
        let initials: String = lower
            .split(|c: char| !c.is_alphanumeric())
            .filter_map(|w| w.chars().next())
            .collect();
        entries.push(SearchEntry {
            name: name.to_string(),
            name_lower: lower,
            initials,
            path: target,
            subtitle: sub.to_string(),
        });
    }

    if let Ok(pd) = std::env::var("ProgramData") {
        scan_shortcuts(
            Path::new(&format!("{pd}\\Microsoft\\Windows\\Start Menu\\Programs")),
            0,
            "",
            &mut entries,
        );
    }
    if let Ok(ad) = std::env::var("APPDATA") {
        scan_shortcuts(
            Path::new(&format!("{ad}\\Microsoft\\Windows\\Start Menu\\Programs")),
            0,
            "",
            &mut entries,
        );
    }
    if let Ok(up) = std::env::var("USERPROFILE") {
        scan_shortcuts(Path::new(&format!("{up}\\Desktop")), 0, "Desktop", &mut entries);
    }

    // Deduplicate by lowercase name cleanly
    let mut seen = std::collections::HashSet::new();
    entries.retain(|e| seen.insert(e.name_lower.clone()));
    entries.sort_by(|a, b| a.name_lower.cmp(&b.name_lower));
    entries
}

pub fn filter_search<'a>(index: &'a [SearchEntry], query: &str, max_results: usize) -> Vec<&'a SearchEntry> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return index.iter().take(max_results).collect();
    }
    let mut scored: Vec<(u32, &'a SearchEntry)> = index
        .iter()
        .filter_map(|e| {
            let score = if e.name_lower == q {
                1000
            } else if e.name_lower.starts_with(&q) {
                900 - (e.name_lower.len() - q.len()).min(100) as u32
            } else if e
                .name_lower
                .split(|c: char| !c.is_alphanumeric())
                .any(|w| w.starts_with(&q))
            {
                760
            } else if e.name_lower.contains(&q) {
                620
            } else if q.len() >= 2 && e.initials.starts_with(&q) {
                560
            } else {
                return None;
            };
            Some((score, e))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name_lower.cmp(&b.1.name_lower)));
    scored.into_iter().take(max_results).map(|(_, e)| e).collect()
}

// ---------------------------------------------------------------- Hidden System Tray Apps (`^`)

#[derive(Clone)]
pub struct TrayEntry {
    pub name: String,
    pub exe_path: String,
    pub icon: Option<IconRgba>,
    pub pids: Vec<u32>,
}

fn reg_read_sz(hkey: HKEY, subkey: *const u16, value_name: &str) -> Option<String> {
    unsafe {
        let wname = wide(value_name);
        let mut bytes: u32 = 0;
        let rc = RegGetValueW(
            hkey,
            subkey,
            wname.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            &mut bytes,
        );
        if rc != 0 || bytes < 2 {
            return None;
        }
        let mut buf = vec![0u16; (bytes as usize / 2) + 1];
        let mut out_bytes = (buf.len() * 2) as u32;
        let rc2 = RegGetValueW(
            hkey,
            subkey,
            wname.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr() as *mut _,
            &mut out_bytes,
        );
        if rc2 != 0 {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..len]).trim().to_string();
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }
}

/// Enumerates currently running background tray apps registered in Windows 11 NotifyIconSettings.
pub fn collect_tray_entries() -> Vec<TrayEntry> {
    // 1. Snapshot running processes: leaf_lower -> pids (lazy OpenProcess only for matching tray apps!)
    let mut running: HashMap<String, Vec<u32>> = HashMap::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if !snap.is_null() && snap != (-1isize as _) {
            let mut pe: PROCESSENTRY32W = std::mem::zeroed();
            pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snap, &mut pe) != 0 {
                loop {
                    let len = pe
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(pe.szExeFile.len());
                    let leaf_lower = String::from_utf16_lossy(&pe.szExeFile[..len]).to_ascii_lowercase();
                    running
                        .entry(leaf_lower)
                        .or_default()
                        .push(pe.th32ProcessID);
                    if Process32NextW(snap, &mut pe) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
    }

    // 2. Match against HKCU\Control Panel\NotifyIconSettings
    let mut out: Vec<TrayEntry> = Vec::new();
    let mut seen_leaf: HashMap<String, usize> = HashMap::new();
    let decoder = tray_icons::Decoder::new();
    unsafe {
        let root_path = wide(r"Control Panel\NotifyIconSettings");
        let mut root: HKEY = null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, root_path.as_ptr(), 0, KEY_READ, &mut root) == 0 {
            let mut idx = 0u32;
            loop {
                let mut name_buf = [0u16; 256];
                let mut name_len = name_buf.len() as u32;
                let rc = RegEnumKeyExW(
                    root,
                    idx,
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                );
                if rc != 0 {
                    break;
                }
                idx += 1;

                if let Some(raw_path) = reg_read_sz(root, name_buf.as_ptr(), "ExecutablePath") {
                    let leaf = raw_path
                        .rsplit(['\\', '/'])
                        .next()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if leaf.is_empty()
                        || matches!(
                            leaf.as_str(),
                            "explorer.exe"
                                | "monotificationux.exe"
                                | "taskmgr.exe"
                                | "lucent-rust.exe"
                                | "shellexperiencehost.exe"
                        )
                    {
                        continue;
                    }
                    if let Some(pids) = running.get(&leaf) {
                        if let Some(&slot) = seen_leaf.get(&leaf) {
                            if out[slot].icon.is_none() {
                                out[slot].icon = decoder
                                    .as_ref()
                                    .and_then(|decoder| decoder.read_snapshot(root, name_buf.as_ptr()))
                                    .filter(|ic| !tray_icons::is_monochrome_white_silhouette(ic));
                            }
                        } else {
                            let mut resolved = String::new();
                            for &pid in pids {
                                let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                                if !proc.is_null() {
                                    let mut buf = [0u16; MAX_PATH as usize * 2];
                                    let mut n = buf.len() as u32;
                                    if QueryFullProcessImageNameW(proc, 0, buf.as_mut_ptr(), &mut n)
                                        != 0
                                        && n > 0
                                    {
                                        resolved = String::from_utf16_lossy(&buf[..n as usize]);
                                    }
                                    CloseHandle(proc);
                                    if !resolved.is_empty() {
                                        break;
                                    }
                                }
                            }
                            let exe_path = if !resolved.is_empty() {
                                resolved
                            } else {
                                raw_path.clone()
                            };
                            let tip = reg_read_sz(root, name_buf.as_ptr(), "InitialTooltip")
                                .filter(|t| t.len() >= 3)
                                .map(|t| t.lines().next().unwrap_or(&t).trim().to_string())
                                .unwrap_or_else(|| friendly_name_from_path(&exe_path, &leaf));
                            let icon = decoder
                                .as_ref()
                                .and_then(|decoder| decoder.read_snapshot(root, name_buf.as_ptr()))
                                .filter(|ic| {
                                    // Prefer full-color `.exe` icon over monochrome-white tray silhouettes (e.g. Telegram)
                                    exe_path.is_empty() || !tray_icons::is_monochrome_white_silhouette(ic)
                                });
                            seen_leaf.insert(leaf, out.len());
                            out.push(TrayEntry {
                                name: tip,
                                exe_path,
                                icon,
                                pids: pids.clone(),
                            });
                        }
                    }
                }
            }
            RegCloseKey(root);
        }
    }

    out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    out
}

pub fn activate_tray_entry(entry: &TrayEntry) {
    // First check if any visible/minimized window of this process exists and surface it
    struct FindCtx {
        pids: Vec<u32>,
        found: HWND,
    }
    unsafe extern "system" fn find_proc_win(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam as *mut FindCtx);
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if ctx.pids.contains(&pid) {
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if (style & WS_CHILD) == 0 && (ex & WS_EX_TOOLWINDOW) == 0 && IsWindowVisible(hwnd) != 0
            {
                ctx.found = hwnd;
                return 0;
            }
        }
        1
    }
    let mut ctx = FindCtx {
        pids: entry.pids.clone(),
        found: null_mut(),
    };
    unsafe {
        EnumWindows(Some(find_proc_win), &mut ctx as *mut FindCtx as LPARAM);
        if !ctx.found.is_null() {
            if IsIconic(ctx.found) != 0 {
                ShowWindowAsync(ctx.found, SW_RESTORE);
            }
            SetForegroundWindow(ctx.found);
            return;
        }
    }
    // Single-instance tray apps surface their UI cleanly when invoked again
    if !entry.exe_path.is_empty() {
        launch_path(&entry.exe_path);
    }
}

pub fn quit_tray_entry(entry: &TrayEntry) {
    for &pid in &entry.pids {
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !h.is_null() {
                let _ = TerminateProcess(h, 0);
                CloseHandle(h);
            }
        }
    }
}

// ---------------------------------------------------------------- Drag & Drop Shortcut Resolver + Settings

const CLSID_SHELL_LINK: GUID = GUID::from_u128(0x00021401_0000_0000_C000_000000000046);
const IID_ISHELL_LINK_W: GUID = GUID::from_u128(0x000214F9_0000_0000_C000_000000000046);
const IID_IPERSIST_FILE: GUID = GUID::from_u128(0x0000010B_0000_0000_C000_000000000046);

/// Resolves a Windows `.lnk` shortcut to its target `.exe` path via COM `IShellLinkW` + `IPersistFile`.
pub fn resolve_lnk_target(lnk_path: &str) -> Option<String> {
    unsafe {
        let com_hr = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let mut sl_ptr: *mut std::ffi::c_void = null_mut();
        let hr = CoCreateInstance(
            &CLSID_SHELL_LINK,
            null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ISHELL_LINK_W,
            &mut sl_ptr,
        );
        if hr < 0 || sl_ptr.is_null() {
            if com_hr >= 0 {
                CoUninitialize();
            }
            return None;
        }
        let sl_vtbl = *(sl_ptr as *const *const usize);
        let qi: unsafe extern "system" fn(
            *mut std::ffi::c_void,
            *const GUID,
            *mut *mut std::ffi::c_void,
        ) -> i32 = std::mem::transmute(*sl_vtbl.add(0));
        let sl_release: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32 =
            std::mem::transmute(*sl_vtbl.add(2));
        let get_path: unsafe extern "system" fn(
            *mut std::ffi::c_void,
            *mut u16,
            i32,
            *mut std::ffi::c_void,
            u32,
        ) -> i32 = std::mem::transmute(*sl_vtbl.add(3));
        // IShellLinkW::GetArguments (vtable slot 10)
        let get_args: unsafe extern "system" fn(*mut std::ffi::c_void, *mut u16, i32) -> i32 =
            std::mem::transmute(*sl_vtbl.add(10));

        let mut pf_ptr: *mut std::ffi::c_void = null_mut();
        let mut resolved: Option<String> = None;
        if qi(sl_ptr, &IID_IPERSIST_FILE, &mut pf_ptr) >= 0 && !pf_ptr.is_null() {
            let pf_vtbl = *(pf_ptr as *const *const usize);
            let pf_release: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32 =
                std::mem::transmute(*pf_vtbl.add(2));
            let load: unsafe extern "system" fn(*mut std::ffi::c_void, *const u16, u32) -> i32 =
                std::mem::transmute(*pf_vtbl.add(5));

            let w_lnk = wide(lnk_path);
            if load(pf_ptr, w_lnk.as_ptr(), 0) >= 0 {
                let mut buf = [0u16; MAX_PATH as usize * 2];
                if get_path(sl_ptr, buf.as_mut_ptr(), buf.len() as i32, null_mut(), 0) >= 0 {
                    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                    let target = String::from_utf16_lossy(&buf[..len]).trim().to_string();
                    if !target.is_empty() && Path::new(&target).exists() {
                        let mut arg_buf = [0u16; 1024];
                        let args = if get_args(sl_ptr, arg_buf.as_mut_ptr(), arg_buf.len() as i32)
                            >= 0
                        {
                            let alen = arg_buf.iter().position(|&c| c == 0).unwrap_or(arg_buf.len());
                            String::from_utf16_lossy(&arg_buf[..alen]).trim().to_string()
                        } else {
                            String::new()
                        };
                        resolved = Some(if args.is_empty() {
                            target
                        } else {
                            format!("\"{target}\" {args}")
                        });
                    }
                }
            }
            pf_release(pf_ptr);
        }
        sl_release(sl_ptr);
        if com_hr >= 0 {
            CoUninitialize();
        }
        resolved
    }
}

/// Converts a dropped file path (`.exe`, `.lnk`, or folder/file) into `(friendly_label, launch_path)`.
pub fn resolve_dropped_app(dropped: &str) -> Option<(String, String)> {
    let p = Path::new(dropped);
    if !p.exists() {
        return None;
    }
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let lnk_stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim()
        .to_string();

    if ext == "lnk" {
        if let Some(target) = resolve_lnk_target(dropped) {
            let label = if !lnk_stem.is_empty() {
                lnk_stem
            } else {
                friendly_name_from_path(&target, "App")
            };
            return Some((label, packaged_pin_target(&target).unwrap_or(target)));
        }
        let label = if !lnk_stem.is_empty() {
            lnk_stem
        } else {
            "Shortcut".to_string()
        };
        return Some((label, dropped.to_string()));
    }

    let label = friendly_name_from_path(dropped, &lnk_stem);
    Some((label, packaged_pin_target(dropped).unwrap_or_else(|| dropped.to_string())))
}

fn settings_file() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("lucent-rust").join("settings.txt"))
}

/// Persisted user dock preferences (`%APPDATA%\lucent-rust\settings.txt`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DockSettings {
    pub auto_hide_dock: bool,
    pub dock_size_pct: u32, // 85, 100, 115, or 130 (multiplied on top of Windows monitor DPI)
    pub show_pin_tab: bool, // Show/hide the protruding Yellow/Green auto-hide pin tab on top of dock
    pub custom_calendar: bool, // Use Lucent Custom Calendar & Focus popup on dock clock click
    pub clock_24h: bool,       // false = 12h AM/PM, true = 24h
    pub clock_show_seconds: bool,
    pub clock_show_day: bool,
    pub clock_show_year: bool,
    pub clock_date_fmt: u8, // 0=Dec 14, 1=14 Dec, 2=14/12, 3=12/14, 4=ISO (YYYY-MM-DD / MM-DD)
    pub focus_auto_dnd: bool, // Automatically enable Windows DND while Focus timer runs
    pub reminder_popups: bool, // Show custom Liquid-Glass alarm popup when a timed reminder is due
    pub reminder_chime: bool,  // Play gentle system chime when a timed reminder fires
    pub reminder_pos: u8,      // 0=Top Center (Island), 1=Bottom Right, 2=Above Dock
    pub reminder_snooze_mins: u8, // 5, 10, or 15 minutes
    pub floating_media_pill: bool, // Isle-style top-center Dynamic-Island Now Playing pill
    pub show_corner_clock: bool,   // Low-opacity bottom-right clock when dock is auto-hidden
    pub opt_eco_mode: bool,        // Put eligible idle background apps into Windows EcoQoS (E-cores)
    pub opt_timer_throttle: bool,  // Suppress background 1ms timer spam (respects self-managed apps)
    pub opt_trim_ram: bool,        // Selectively trim idle background working sets (60s cooldown)
    pub opt_auto_restore: bool,    // Automatically restore Eco-throttled apps on foreground focus
    pub opt_clean_temp: bool,      // Opt-in: remove >24h old unlocked files from %TEMP%
    pub opt_auto_eco_battery: bool, // Opt-in: auto Eco-throttle idle background apps when on battery
    pub opt_auto_boost_fullscreen: bool, // Opt-in: auto Eco-throttle idle background apps in fullscreen
    pub glass_theme: u8,           // 0=Obsidian, 1=Midnight, 2=Emerald, 3=Frosted Graphite, 4=Windows Accent
    pub monitor_mode: u8,          // 0=Primary, 1=Follow Cursor, 2+=Fixed Monitor (idx = mode - 2)
    pub tray_drives_expanded: bool, // Remember More/Less state for Drives strip in Hidden Icons (`^`)
    pub media_lyrics_mode: u8,     // 0=Off, 1=Auto (Songs), 2=Always On
    pub media_auto_pip: bool,      // Auto Picture-in-Picture when minimizing playing video
    pub media_speed_max_x10: u8,   // Max playback speed x10 (20=2.0x, 30=3.0x default, 40=4.0x, 50=5.0x)
    pub media_ambient_glow: bool,  // Album-art ambient color tint on Floating Media Pill
    pub media_click_focus: bool,   // Clicking Floating Media Pill jumps to running media app/tab
    pub media_always_show: bool,   // Keep Media Pill visible even while viewing source window or paused
    pub media_dock_edge: u8,       // 0=Top, 1=Left, 2=Right
    pub media_top_x_pct: u16,      // 0..=1000 horizontal anchor along Top edge (500 = center)
    pub media_side_y_pct: u16,     // 0..=1000 vertical anchor along Left/Right edge (320 default)
}

impl Default for DockSettings {
    fn default() -> Self {
        Self {
            auto_hide_dock: true,
            dock_size_pct: 100,
            show_pin_tab: true,
            custom_calendar: true,
            clock_24h: false,
            clock_show_seconds: false,
            clock_show_day: true,
            clock_show_year: false,
            clock_date_fmt: 0,
            focus_auto_dnd: true,
            reminder_popups: true,
            reminder_chime: true,
            reminder_pos: 0,
            reminder_snooze_mins: 5,
            floating_media_pill: true,
            show_corner_clock: true,
            opt_eco_mode: true,
            opt_timer_throttle: true,
            opt_trim_ram: true,
            opt_auto_restore: true,
            opt_clean_temp: false,
            opt_auto_eco_battery: false,
            opt_auto_boost_fullscreen: false,
            glass_theme: 0,
            monitor_mode: 0,
            tray_drives_expanded: false,
            media_lyrics_mode: 1,
            media_auto_pip: true,
            media_speed_max_x10: 30,
            media_ambient_glow: true,
            media_click_focus: true,
            media_always_show: false,
            media_dock_edge: 0,
            media_top_x_pct: 500,
            media_side_y_pct: 320,
        }
    }
}

fn parse_bool_pref(val: &str) -> bool {
    let t = val.trim();
    t != "0" && !t.eq_ignore_ascii_case("false")
}

pub fn load_dock_settings() -> DockSettings {
    let mut s = DockSettings::default();
    if let Some(path) = settings_file() {
        if let Ok(content) = std::fs::read_to_string(path) {
            for line in content.lines() {
                if let Some(val) = line.strip_prefix("auto_hide_dock=") {
                    s.auto_hide_dock = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("dock_size_pct=") {
                    if let Ok(n) = val.trim().parse::<u32>() {
                        if matches!(n, 85 | 100 | 115 | 130) {
                            s.dock_size_pct = n;
                        }
                    }
                } else if let Some(val) = line.strip_prefix("show_pin_tab=") {
                    s.show_pin_tab = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("custom_calendar=") {
                    s.custom_calendar = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("clock_24h=") {
                    s.clock_24h = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("clock_show_seconds=") {
                    s.clock_show_seconds = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("clock_show_day=") {
                    s.clock_show_day = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("clock_show_year=") {
                    s.clock_show_year = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("clock_date_fmt=") {
                    if let Ok(n) = val.trim().parse::<u8>() {
                        if n <= 4 {
                            s.clock_date_fmt = n;
                        }
                    }
                } else if let Some(val) = line.strip_prefix("focus_auto_dnd=") {
                    s.focus_auto_dnd = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("reminder_popups=") {
                    s.reminder_popups = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("reminder_chime=") {
                    s.reminder_chime = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("reminder_pos=") {
                    if let Ok(n) = val.trim().parse::<u8>() {
                        if n <= 2 {
                            s.reminder_pos = n;
                        }
                    }
                } else if let Some(val) = line.strip_prefix("reminder_snooze_mins=") {
                    if let Ok(n) = val.trim().parse::<u8>() {
                        if matches!(n, 5 | 10 | 15) {
                            s.reminder_snooze_mins = n;
                        }
                    }
                } else if let Some(val) = line.strip_prefix("floating_media_pill=") {
                    s.floating_media_pill = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("show_corner_clock=") {
                    s.show_corner_clock = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("opt_eco_mode=") {
                    s.opt_eco_mode = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("opt_timer_throttle=") {
                    s.opt_timer_throttle = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("opt_trim_ram=") {
                    s.opt_trim_ram = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("opt_auto_restore=") {
                    s.opt_auto_restore = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("opt_clean_temp=") {
                    s.opt_clean_temp = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("opt_auto_eco_battery=") {
                    s.opt_auto_eco_battery = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("opt_auto_boost_fullscreen=") {
                    s.opt_auto_boost_fullscreen = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("glass_theme=") {
                    if let Ok(n) = val.trim().parse::<u8>() {
                        if n <= 4 {
                            s.glass_theme = n;
                        }
                    }
                } else if let Some(val) = line.strip_prefix("monitor_mode=") {
                    if let Ok(n) = val.trim().parse::<u8>() {
                        if n <= 17 {
                            s.monitor_mode = n;
                        }
                    }
                } else if let Some(val) = line.strip_prefix("tray_drives_expanded=") {
                    s.tray_drives_expanded = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("media_lyrics_mode=") {
                    if let Ok(n) = val.trim().parse::<u8>() {
                        if n <= 2 {
                            s.media_lyrics_mode = n;
                        }
                    }
                } else if let Some(val) = line.strip_prefix("media_auto_pip=") {
                    s.media_auto_pip = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("media_speed_max_x10=") {
                    if let Ok(n) = val.trim().parse::<u8>() {
                        if matches!(n, 20 | 30 | 40 | 50) {
                            s.media_speed_max_x10 = n;
                        }
                    }
                } else if let Some(val) = line.strip_prefix("media_ambient_glow=") {
                    s.media_ambient_glow = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("media_click_focus=") {
                    s.media_click_focus = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("media_always_show=") {
                    s.media_always_show = parse_bool_pref(val);
                } else if let Some(val) = line.strip_prefix("media_dock_edge=") {
                    if let Ok(v) = val.trim().parse::<u8>() {
                        s.media_dock_edge = v.min(2);
                    }
                } else if let Some(val) = line.strip_prefix("media_top_x_pct=") {
                    if let Ok(v) = val.trim().parse::<u16>() {
                        s.media_top_x_pct = v.min(1000);
                    }
                } else if let Some(val) = line.strip_prefix("media_side_y_pct=") {
                    if let Ok(v) = val.trim().parse::<u16>() {
                        s.media_side_y_pct = v.min(1000);
                    }
                }
            }
        }
    }
    s
}

pub fn save_dock_settings(s: &DockSettings) {
    if let Some(path) = settings_file() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let b = |v: bool| if v { 1u8 } else { 0u8 };
        let _ = std::fs::write(
            path,
            format!(
                "auto_hide_dock={}\ndock_size_pct={}\nshow_pin_tab={}\ncustom_calendar={}\nclock_24h={}\nclock_show_seconds={}\nclock_show_day={}\nclock_show_year={}\nclock_date_fmt={}\nfocus_auto_dnd={}\nreminder_popups={}\nreminder_chime={}\nreminder_pos={}\nreminder_snooze_mins={}\nfloating_media_pill={}\nshow_corner_clock={}\nopt_eco_mode={}\nopt_timer_throttle={}\nopt_trim_ram={}\nopt_auto_restore={}\nopt_clean_temp={}\nopt_auto_eco_battery={}\nopt_auto_boost_fullscreen={}\nglass_theme={}\nmonitor_mode={}\ntray_drives_expanded={}\nmedia_lyrics_mode={}\nmedia_auto_pip={}\nmedia_speed_max_x10={}\nmedia_ambient_glow={}\nmedia_click_focus={}\nmedia_always_show={}\nmedia_dock_edge={}\nmedia_top_x_pct={}\nmedia_side_y_pct={}\n",
                b(s.auto_hide_dock),
                s.dock_size_pct,
                b(s.show_pin_tab),
                b(s.custom_calendar),
                b(s.clock_24h),
                b(s.clock_show_seconds),
                b(s.clock_show_day),
                b(s.clock_show_year),
                s.clock_date_fmt.min(4),
                b(s.focus_auto_dnd),
                b(s.reminder_popups),
                b(s.reminder_chime),
                s.reminder_pos.min(2),
                s.reminder_snooze_mins,
                b(s.floating_media_pill),
                b(s.show_corner_clock),
                b(s.opt_eco_mode),
                b(s.opt_timer_throttle),
                b(s.opt_trim_ram),
                b(s.opt_auto_restore),
                b(s.opt_clean_temp),
                b(s.opt_auto_eco_battery),
                b(s.opt_auto_boost_fullscreen),
                s.glass_theme.min(4),
                s.monitor_mode.min(17),
                b(s.tray_drives_expanded),
                s.media_lyrics_mode.min(2),
                b(s.media_auto_pip),
                s.media_speed_max_x10,
                b(s.media_ambient_glow),
                b(s.media_click_focus),
                b(s.media_always_show),
                s.media_dock_edge.min(2),
                s.media_top_x_pct.min(1000),
                s.media_side_y_pct.min(1000),
            ),
        );
    }
}

/// Finds the top-level window matching the currently playing SMTC `source_app` and `media_title`.
pub fn find_media_source_window(source_app: &str, media_title: &str) -> Option<HWND> {
    struct MatchCtx {
        src_lower: String,
        title_needle: String,
        best_hwnd: HWND,
        best_score: i32,
    }

    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam as *mut MatchCtx);
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex & (WS_EX_TOOLWINDOW | WS_EX_TOPMOST)) != 0 {
            return 1;
        }
        let title = get_window_title(hwnd);
        if title.is_empty() {
            return 1;
        }
        let exe_stem = get_exe_path(hwnd)
            .and_then(|p| {
                Path::new(&p)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_ascii_lowercase())
            })
            .unwrap_or_default();
        if exe_stem.is_empty() || exe_stem == "lucent-rust" {
            return 1;
        }

        let mut score = 0i32;
        let src = &ctx.src_lower;
        if !src.is_empty() {
            let browser_match = (src.contains("chrome") && exe_stem == "chrome")
                || (src.contains("edge") && exe_stem == "msedge")
                || (src.contains("brave") && exe_stem == "brave")
                || (src.contains("firefox") && exe_stem == "firefox")
                || (src.contains("opera") && exe_stem == "opera")
                || (src.contains("vivaldi") && exe_stem == "vivaldi")
                || (src.contains("arc") && exe_stem == "arc")
                || (src.contains("zen") && exe_stem == "zen");
            if browser_match || exe_stem == *src {
                score += 60;
            } else if src.contains(&exe_stem) || exe_stem.contains(src.as_str()) {
                score += 45;
            } else if src.contains("spotify") && exe_stem.contains("spotify") {
                score += 60;
            }
        }

        let title_low = title.to_ascii_lowercase();
        if !ctx.title_needle.is_empty() && title_low.contains(&ctx.title_needle) {
            score += 100;
        }

        if score > ctx.best_score {
            ctx.best_score = score;
            ctx.best_hwnd = hwnd;
        }
        1
    }

    let needle: String = media_title
        .trim()
        .to_ascii_lowercase()
        .chars()
        .take(14)
        .collect();
    let mut ctx = MatchCtx {
        src_lower: source_app.trim().to_ascii_lowercase(),
        title_needle: needle,
        best_hwnd: null_mut(),
        best_score: 0,
    };
    unsafe {
        EnumWindows(Some(enum_cb), &mut ctx as *mut MatchCtx as LPARAM);
        if !ctx.best_hwnd.is_null() && IsWindow(ctx.best_hwnd) != 0 {
            Some(ctx.best_hwnd)
        } else {
            None
        }
    }
}

/// Restores (preserving maximized/normal state) and focuses a specific window handle.
pub fn focus_hwnd_preserve_state(hwnd: HWND) {
    unsafe {
        if !hwnd.is_null() && IsWindow(hwnd) != 0 {
            restore_and_focus_window(hwnd, "");
        }
    }
}

/// Finds, restores (if minimized), and brings to the foreground the top-level window matching the
/// currently playing SMTC `source_app` (e.g. Chrome, Edge, Spotify, VLC) and `media_title`.
pub fn focus_media_source_window(source_app: &str, media_title: &str) -> bool {
    if let Some(hwnd) = find_media_source_window(source_app, media_title) {
        focus_hwnd_preserve_state(hwnd);
        true
    } else {
        false
    }
}

#[cfg(test)]
mod icon_and_search_tests {
    use super::*;

    #[test]
    fn quick_search_and_tray_icons_resolve_cleanly() {
        let idx = build_search_index();
        assert!(idx.len() >= 10, "expected >=10 indexed apps, got {}", idx.len());
        for must_have in ["calculator", "settings", "notepad", "file explorer"] {
            let entry = idx
                .iter()
                .find(|e| e.name_lower == must_have)
                .unwrap_or_else(|| panic!("missing built-in/UWP search entry: {must_have}"));
            let icon = extract_best_icon(&entry.path, null_mut());
            assert!(
                icon.is_some(),
                "expected crisp icon for '{}' (path={})",
                entry.name,
                entry.path
            );
        }

        // Verify pure-white monochrome silhouette detector (e.g. Telegram tray) vs full-color icons
        let white_icon = IconRgba {
            w: 16,
            h: 16,
            bgra: vec![255u8; 16 * 16 * 4],
        };
        assert!(tray_icons::is_monochrome_white_silhouette(&white_icon));
        let mut blue_bgra = vec![0u8; 16 * 16 * 4];
        for px in blue_bgra.chunks_exact_mut(4) {
            px[0] = 235; // B
            px[1] = 160; // G
            px[2] = 40;  // R
            px[3] = 255; // A
        }
        let blue_icon = IconRgba {
            w: 16,
            h: 16,
            bgra: blue_bgra,
        };
        assert!(!tray_icons::is_monochrome_white_silhouette(&blue_icon));
    }
}
