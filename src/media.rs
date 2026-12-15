//! Pure-Rust native WinRT SMTC (`Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager`)
//! Now Playing reader and transport controls (Prev / Play-Pause / Next) with zero external crates.
//! Queried on-demand so idle CPU and RAM stay ~0 when nothing is open.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MediaSnapshot {
    pub has_session: bool,
    pub playing: bool,
    pub title: String,
    pub artist: String,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MediaAction {
    Prev,
    TogglePlayPause,
    Next,
}

const IID_IASYNC_INFO: GUID = GUID {
    data1: 0x0000_0036,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

// IGlobalSystemMediaTransportControlsSessionManagerStatics
const IID_SMTC_MANAGER_STATICS: GUID = GUID {
    data1: 0x2050_C4EE,
    data2: 0x11A0,
    data3: 0x57DE,
    data4: [0xAE, 0xD7, 0xC9, 0x7C, 0x70, 0x33, 0x82, 0x45],
};

struct CombaseMediaProcs {
    create_hstr: unsafe extern "system" fn(*const u16, u32, *mut *mut c_void) -> i32,
    delete_hstr: unsafe extern "system" fn(*mut c_void) -> i32,
    get_raw_buf: unsafe extern "system" fn(*mut c_void, *mut u32) -> *const u16,
    get_factory: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn combase_media_procs() -> Option<&'static CombaseMediaProcs> {
    static CACHE: OnceLock<Option<CombaseMediaProcs>> = OnceLock::new();
    CACHE
        .get_or_init(|| unsafe {
            let dll = wide_z("combase.dll");
            let hmod = LoadLibraryW(dll.as_ptr());
            if hmod.is_null() {
                return None;
            }
            Some(CombaseMediaProcs {
                create_hstr: std::mem::transmute(GetProcAddress(
                    hmod,
                    b"WindowsCreateString\0".as_ptr(),
                )?),
                delete_hstr: std::mem::transmute(GetProcAddress(
                    hmod,
                    b"WindowsDeleteString\0".as_ptr(),
                )?),
                get_raw_buf: std::mem::transmute(GetProcAddress(
                    hmod,
                    b"WindowsGetStringRawBuffer\0".as_ptr(),
                )?),
                get_factory: std::mem::transmute(GetProcAddress(
                    hmod,
                    b"RoGetActivationFactory\0".as_ptr(),
                )?),
            })
        })
        .as_ref()
}

unsafe fn com_release(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    let vtbl = *(obj as *const *const usize);
    let release: unsafe extern "system" fn(*mut c_void) -> u32 =
        std::mem::transmute(*vtbl.add(2));
    release(obj);
}

unsafe fn hstr_to_string(cb: &CombaseMediaProcs, hs: *mut c_void) -> String {
    if hs.is_null() {
        return String::new();
    }
    let mut len = 0u32;
    let ptr = (cb.get_raw_buf)(hs, &mut len);
    let s = if !ptr.is_null() && len > 0 {
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len as usize))
            .trim()
            .to_string()
    } else {
        String::new()
    };
    let _ = (cb.delete_hstr)(hs);
    s
}

unsafe fn winrt_wait_async(op: *mut c_void, max_ms: u32) -> bool {
    if op.is_null() {
        return false;
    }
    let vtbl = *(op as *const *const usize);
    let qi: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32 =
        std::mem::transmute(*vtbl.add(0));
    let mut info: *mut c_void = null_mut();
    if qi(op, &IID_IASYNC_INFO, &mut info) < 0 || info.is_null() {
        return false;
    }
    let ivtbl = *(info as *const *const usize);
    let get_status: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 =
        std::mem::transmute(*ivtbl.add(7));
    let mut completed = false;
    let mut waited = 0u32;
    while waited < max_ms {
        let mut st = 0i32;
        if get_status(info, &mut st) < 0 {
            break;
        }
        if st == 1 {
            completed = true;
            break;
        }
        if st != 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(8));
        waited += 8;
    }
    com_release(info);
    completed
}

unsafe fn get_current_smtc_session(cb: &CombaseMediaProcs) -> Option<*mut c_void> {
    let cls_w = wide_z("Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager");
    let mut hcls: *mut c_void = null_mut();
    if (cb.create_hstr)(cls_w.as_ptr(), (cls_w.len() - 1) as u32, &mut hcls) < 0 || hcls.is_null() {
        return None;
    }
    let mut factory: *mut c_void = null_mut();
    let hr = (cb.get_factory)(hcls, &IID_SMTC_MANAGER_STATICS, &mut factory);
    let _ = (cb.delete_hstr)(hcls);
    if hr < 0 || factory.is_null() {
        return None;
    }

    let fvtbl = *(factory as *const *const usize);
    let request_async: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
        std::mem::transmute(*fvtbl.add(6));
    let mut op: *mut c_void = null_mut();
    let hr_req = request_async(factory, &mut op);
    com_release(factory);
    if hr_req < 0 || op.is_null() {
        return None;
    }

    let mut mgr: *mut c_void = null_mut();
    if winrt_wait_async(op, 220) {
        let ovtbl = *(op as *const *const usize);
        let get_results: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            std::mem::transmute(*ovtbl.add(8));
        let _ = get_results(op, &mut mgr);
    }
    com_release(op);
    if mgr.is_null() {
        return None;
    }

    let mvtbl = *(mgr as *const *const usize);
    let get_cur: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
        std::mem::transmute(*mvtbl.add(6));
    let mut session: *mut c_void = null_mut();
    let hr_cur = get_cur(mgr, &mut session);
    com_release(mgr);
    if hr_cur < 0 || session.is_null() {
        return None;
    }
    Some(session)
}

unsafe fn read_media_snapshot_inner(cb: &CombaseMediaProcs) -> MediaSnapshot {
    let mut snap = MediaSnapshot::default();
    if let Some(session) = get_current_smtc_session(cb) {
        let svtbl = *(session as *const *const usize);

        // 1. PlaybackInfo -> Playing vs Paused (slot 9)
        let get_pb: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            std::mem::transmute(*svtbl.add(9));
        let mut pb: *mut c_void = null_mut();
        if get_pb(session, &mut pb) >= 0 && !pb.is_null() {
            let pvtbl = *(pb as *const *const usize);
            let get_status: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 =
                std::mem::transmute(*pvtbl.add(7));
            let mut status = 0i32;
            if get_status(pb, &mut status) >= 0 {
                // GlobalSystemMediaTransportControlsSessionPlaybackStatus: 4 = Playing
                snap.playing = status == 4;
            }
            com_release(pb);
        }

        // 2. TryGetMediaPropertiesAsync -> Title + Artist (slot 7)
        let get_props_async: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            std::mem::transmute(*svtbl.add(7));
        let mut op: *mut c_void = null_mut();
        if get_props_async(session, &mut op) >= 0 && !op.is_null() {
            if winrt_wait_async(op, 220) {
                let ovtbl = *(op as *const *const usize);
                let get_res: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                    std::mem::transmute(*ovtbl.add(8));
                let mut props: *mut c_void = null_mut();
                if get_res(op, &mut props) >= 0 && !props.is_null() {
                    let prvtbl = *(props as *const *const usize);
                    let get_title: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                        std::mem::transmute(*prvtbl.add(6));
                    let get_artist: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                        std::mem::transmute(*prvtbl.add(9));
                    let mut hs_t: *mut c_void = null_mut();
                    let mut hs_a: *mut c_void = null_mut();
                    if get_title(props, &mut hs_t) >= 0 {
                        snap.title = hstr_to_string(cb, hs_t);
                    }
                    if get_artist(props, &mut hs_a) >= 0 {
                        snap.artist = hstr_to_string(cb, hs_a);
                    }
                    com_release(props);
                }
            }
            com_release(op);
        }

        if !snap.title.is_empty() || !snap.artist.is_empty() {
            snap.has_session = true;
        }
        com_release(session);
    }
    snap
}

/// Reads the live active Windows media session (Spotify, Chrome, Edge, YouTube, VLC, etc.).
pub fn read_media_snapshot() -> MediaSnapshot {
    let Some(cb) = combase_media_procs() else {
        return MediaSnapshot::default();
    };
    unsafe {
        let mut hr_co = CoInitializeEx(null(), COINIT_MULTITHREADED as u32);
        let mut co_owned = hr_co >= 0;
        if hr_co < 0 {
            hr_co = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
            co_owned = hr_co >= 0;
        }

        let snap = read_media_snapshot_inner(cb);

        if co_owned {
            CoUninitialize();
        }
        snap
    }
}

static WATCHER_RUN: AtomicBool = AtomicBool::new(false);
static WATCHER_ENABLED: AtomicBool = AtomicBool::new(true);
static WATCHED_MEDIA: OnceLock<Mutex<Option<MediaSnapshot>>> = OnceLock::new();

fn watched_slot() -> &'static Mutex<Option<MediaSnapshot>> {
    WATCHED_MEDIA.get_or_init(|| Mutex::new(None))
}

pub fn set_media_watcher_enabled(enabled: bool) {
    WATCHER_ENABLED.store(enabled, Ordering::Relaxed);
}

pub fn take_watched_media() -> Option<MediaSnapshot> {
    watched_slot().lock().ok().and_then(|mut g| g.take())
}

pub fn stop_media_watcher() {
    WATCHER_RUN.store(false, Ordering::Relaxed);
}

/// Starts a single ultra-lightweight SMTC watcher thread (COM initialized once, zero thread churn,
/// only notifies the UI thread when track or play/pause state actually changes!).
pub fn start_media_watcher(notify_hwnd: HWND, msg: u32, enabled: bool) {
    if WATCHER_RUN.swap(true, Ordering::SeqCst) {
        WATCHER_ENABLED.store(enabled, Ordering::Relaxed);
        return;
    }
    WATCHER_ENABLED.store(enabled, Ordering::Relaxed);
    let hwnd_raw = notify_hwnd as isize;
    let _ = std::thread::Builder::new()
        .name("lucent-media-watch".into())
        .spawn(move || unsafe {
            let hr_co = CoInitializeEx(null(), COINIT_MULTITHREADED as u32);
            let co_owned = hr_co >= 0;
            let mut last = MediaSnapshot::default();

            while WATCHER_RUN.load(Ordering::Relaxed) {
                if WATCHER_ENABLED.load(Ordering::Relaxed) {
                    if let Some(cb) = combase_media_procs() {
                        let snap = read_media_snapshot_inner(cb);
                        if snap != last {
                            last = snap.clone();
                            if let Ok(mut g) = watched_slot().lock() {
                                *g = Some(snap);
                            }
                            PostMessageW(hwnd_raw as HWND, msg, 0, 0);
                        }
                    }
                }
                // Gentle 1.2s cadence sliced into 150ms sleeps for instant clean shutdown
                for _ in 0..8 {
                    if !WATCHER_RUN.load(Ordering::Relaxed) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(150));
                }
            }

            if co_owned {
                CoUninitialize();
            }
        });
}

unsafe fn send_media_vk(vk: u16) {
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: 0,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
    ];
    SendInput(
        inputs.len() as u32,
        inputs.as_ptr(),
        std::mem::size_of::<INPUT>() as i32,
    );
}

/// Triggers Prev / Play-Pause / Next directly via WinRT SMTC (fallback: native media keys).
pub fn send_media_action(action: MediaAction) {
    let mut handled = false;
    if let Some(cb) = combase_media_procs() {
        unsafe {
            let mut hr_co = CoInitializeEx(null(), COINIT_MULTITHREADED as u32);
            let mut co_owned = hr_co >= 0;
            if hr_co < 0 {
                hr_co = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
                co_owned = hr_co >= 0;
            }
            if let Some(session) = get_current_smtc_session(cb) {
                let svtbl = *(session as *const *const usize);
                let slot = match action {
                    MediaAction::Next => 16,
                    MediaAction::Prev => 17,
                    MediaAction::TogglePlayPause => 20,
                };
                let act_fn: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                    std::mem::transmute(*svtbl.add(slot));
                let mut op: *mut c_void = null_mut();
                if act_fn(session, &mut op) >= 0 && !op.is_null() {
                    handled = winrt_wait_async(op, 220);
                    com_release(op);
                }
                com_release(session);
            }
            if co_owned {
                CoUninitialize();
            }
        }
    }
    if !handled {
        unsafe {
            let vk: u16 = match action {
                MediaAction::Next => 0xB0,            // VK_MEDIA_NEXT_TRACK
                MediaAction::Prev => 0xB1,            // VK_MEDIA_PREV_TRACK
                MediaAction::TogglePlayPause => 0xB3, // VK_MEDIA_PLAY_PAUSE
            };
            send_media_vk(vk);
        }
    }
}
