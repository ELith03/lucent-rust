//! Pure-Rust native WinRT SMTC (`Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager`)
//! Now Playing reader and transport controls (Prev / Play-Pause / Next) with zero external crates.
//! Queried on-demand so idle CPU and RAM stay ~0 when nothing is open.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{FILETIME, HWND};
use windows_sys::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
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
    pub source_app: String,   // e.g. "Chrome", "MSEdge", "SpotifyAB.SpotifyMusic..."
    pub start_ticks: i64,     // 100ns ticks (usually 0)
    pub duration_ms: u64,     // total length in ms (0 if live stream / unknown)
    pub position_ms: u64,     // position in ms at pos_updated_ft
    pub pos_updated_ft: i64,  // UTC FILETIME (100ns ticks since 1601-01-01)
}

impl MediaSnapshot {
    /// Returns the smoothly interpolated current playback position in milliseconds (0 WinRT calls!).
    pub fn live_position_ms(&self) -> u64 {
        if self.duration_ms == 0 {
            return 0;
        }
        if !self.playing || self.pos_updated_ft <= 0 {
            return self.position_ms.min(self.duration_ms);
        }
        let now_ft = current_filetime_i64();
        let delta_ms = if now_ft > self.pos_updated_ft {
            ((now_ft - self.pos_updated_ft) / 10_000) as u64
        } else {
            0
        };
        self.position_ms.saturating_add(delta_ms).min(self.duration_ms)
    }
}

pub fn format_media_time(ms: u64) -> String {
    let total_secs = ms / 1000;
    let h = total_secs / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn current_filetime_i64() -> i64 {
    unsafe {
        let mut ft = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        GetSystemTimeAsFileTime(&mut ft);
        ((ft.dwHighDateTime as i64) << 32) | (ft.dwLowDateTime as i64)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MediaAction {
    Prev,
    TogglePlayPause,
    Next,
    SeekMs(u64),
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

unsafe fn acquire_smtc_manager(cb: &CombaseMediaProcs) -> Option<*mut c_void> {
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
        None
    } else {
        Some(mgr)
    }
}

unsafe fn get_session_from_manager(mgr: *mut c_void) -> Result<Option<*mut c_void>, i32> {
    let mvtbl = *(mgr as *const *const usize);
    let get_cur: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
        std::mem::transmute(*mvtbl.add(6));
    let mut session: *mut c_void = null_mut();
    let hr = get_cur(mgr, &mut session);
    if hr < 0 {
        Err(hr)
    } else if session.is_null() {
        Ok(None)
    } else {
        Ok(Some(session))
    }
}

unsafe fn get_current_smtc_session(cb: &CombaseMediaProcs) -> Option<*mut c_void> {
    let mgr = acquire_smtc_manager(cb)?;
    let res = get_session_from_manager(mgr);
    com_release(mgr);
    res.ok().flatten()
}

unsafe fn read_session_playback_and_timeline(session: *mut c_void, snap: &mut MediaSnapshot) {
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

    // 2. GetTimelineProperties (slot 8) -> StartTime(6), EndTime(7), Position(10), LastUpdatedTime(11)
    let get_tl: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
        std::mem::transmute(*svtbl.add(8));
    let mut tl: *mut c_void = null_mut();
    if get_tl(session, &mut tl) >= 0 && !tl.is_null() {
        let tvtbl = *(tl as *const *const usize);
        let get_start: unsafe extern "system" fn(*mut c_void, *mut i64) -> i32 =
            std::mem::transmute(*tvtbl.add(6));
        let get_end: unsafe extern "system" fn(*mut c_void, *mut i64) -> i32 =
            std::mem::transmute(*tvtbl.add(7));
        let get_pos: unsafe extern "system" fn(*mut c_void, *mut i64) -> i32 =
            std::mem::transmute(*tvtbl.add(10));
        let get_upd: unsafe extern "system" fn(*mut c_void, *mut i64) -> i32 =
            std::mem::transmute(*tvtbl.add(11));
        let mut st = 0i64;
        let mut en = 0i64;
        let mut pos = 0i64;
        let mut upd = 0i64;
        let _ = get_start(tl, &mut st);
        let _ = get_end(tl, &mut en);
        let _ = get_pos(tl, &mut pos);
        let _ = get_upd(tl, &mut upd);
        if en > st {
            snap.start_ticks = st;
            snap.duration_ms = (en.saturating_sub(st) / 10_000) as u64;
            snap.position_ms = (pos.saturating_sub(st).max(0) / 10_000) as u64;
            snap.pos_updated_ft = if upd > 0 { upd } else { current_filetime_i64() };
        }
        com_release(tl);
    }
}

unsafe fn read_session_snapshot(cb: &CombaseMediaProcs, session: *mut c_void) -> MediaSnapshot {
    let mut snap = MediaSnapshot::default();
    let svtbl = *(session as *const *const usize);

    // 0. get_SourceAppUserModelId (slot 6) -> identifies Chrome / Edge / Spotify / VLC
    let get_src: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
        std::mem::transmute(*svtbl.add(6));
    let mut hs_src: *mut c_void = null_mut();
    if get_src(session, &mut hs_src) >= 0 {
        snap.source_app = hstr_to_string(cb, hs_src);
    }

    read_session_playback_and_timeline(session, &mut snap);

    // 3. TryGetMediaPropertiesAsync -> Title + Artist (slot 7)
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
    snap
}

unsafe fn read_media_snapshot_inner(cb: &CombaseMediaProcs) -> MediaSnapshot {
    if let Some(session) = get_current_smtc_session(cb) {
        let snap = read_session_snapshot(cb, session);
        com_release(session);
        snap
    } else {
        MediaSnapshot::default()
    }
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

struct WatcherCtrl {
    run: bool,
    enabled: bool,
}

static WATCHER_CTRL: OnceLock<(Mutex<WatcherCtrl>, Condvar)> = OnceLock::new();
static WATCHED_MEDIA: OnceLock<Mutex<Option<MediaSnapshot>>> = OnceLock::new();

fn watcher_ctrl() -> &'static (Mutex<WatcherCtrl>, Condvar) {
    WATCHER_CTRL.get_or_init(|| {
        (
            Mutex::new(WatcherCtrl {
                run: false,
                enabled: true,
            }),
            Condvar::new(),
        )
    })
}

fn watched_slot() -> &'static Mutex<Option<MediaSnapshot>> {
    WATCHED_MEDIA.get_or_init(|| Mutex::new(None))
}

fn media_changed_semantically(a: &MediaSnapshot, b: &MediaSnapshot) -> bool {
    if a.has_session != b.has_session
        || a.playing != b.playing
        || a.title != b.title
        || a.artist != b.artist
        || a.source_app != b.source_app
        || a.duration_ms != b.duration_ms
    {
        return true;
    }
    // Only wake UI for timeline updates when an external seek jumped >1.5s from local interpolation!
    a.has_session
        && a.duration_ms > 0
        && a.live_position_ms().abs_diff(b.live_position_ms()) > 1_500
}

pub fn set_media_watcher_enabled(enabled: bool) {
    let (mu, cv) = watcher_ctrl();
    if let Ok(mut g) = mu.lock() {
        g.enabled = enabled;
        cv.notify_all();
    }
}

pub fn take_watched_media() -> Option<MediaSnapshot> {
    watched_slot().lock().ok().and_then(|mut g| g.take())
}

pub fn stop_media_watcher() {
    let (mu, cv) = watcher_ctrl();
    if let Ok(mut g) = mu.lock() {
        g.run = false;
        cv.notify_all();
    }
}

/// Starts a single ultra-lightweight SMTC watcher thread (COM + SessionManager cached once,
/// 0 wakeups/sec when disabled via Condvar, and only notifies UI on semantic changes or external seeks!).
pub fn start_media_watcher(notify_hwnd: HWND, msg: u32, enabled: bool) {
    let (mu, cv) = watcher_ctrl();
    {
        let Ok(mut g) = mu.lock() else {
            return;
        };
        g.enabled = enabled;
        if g.run {
            cv.notify_all();
            return;
        }
        g.run = true;
    }
    let hwnd_raw = notify_hwnd as isize;
    let spawned = std::thread::Builder::new()
        .name("lucent-media-watch".into())
        .spawn(move || unsafe {
            let hr_co = CoInitializeEx(null(), COINIT_MULTITHREADED as u32);
            let co_owned = hr_co >= 0;
            let mut last = MediaSnapshot::default();
            let mut cached_mgr: Option<*mut c_void> = None;
            let mut was_enabled = false;

            loop {
                let (run, en) = {
                    let (mu, cv) = watcher_ctrl();
                    let Ok(mut g) = mu.lock() else {
                        break;
                    };
                    while g.run && !g.enabled {
                        was_enabled = false;
                        // Release cached SMTC manager while disabled so idle RAM stays minimal
                        if let Some(m) = cached_mgr.take() {
                            com_release(m);
                        }
                        g = match cv.wait(g) {
                            Ok(guard) => guard,
                            Err(_) => return,
                        };
                    }
                    (g.run, g.enabled)
                };
                if !run {
                    break;
                }
                if en {
                    if !was_enabled {
                        // Force fresh UI sync when re-enabled
                        last = MediaSnapshot::default();
                        was_enabled = true;
                    }
                    if let Some(cb) = combase_media_procs() {
                        if cached_mgr.is_none() {
                            cached_mgr = acquire_smtc_manager(cb);
                        }
                        let snap = if let Some(mgr) = cached_mgr {
                            match get_session_from_manager(mgr) {
                                Ok(Some(session)) => {
                                    let s = read_session_snapshot(cb, session);
                                    com_release(session);
                                    s
                                }
                                Ok(None) => MediaSnapshot::default(),
                                Err(_) => {
                                    com_release(mgr);
                                    cached_mgr = None;
                                    MediaSnapshot::default()
                                }
                            }
                        } else {
                            MediaSnapshot::default()
                        };
                        if media_changed_semantically(&snap, &last) {
                            last = snap.clone();
                            if let Ok(mut g) = watched_slot().lock() {
                                *g = Some(snap);
                            }
                            PostMessageW(hwnd_raw as HWND, msg, 0, 0);
                        }
                    }
                }

                // Gentle 1.2s cadence with instant Condvar wake on toggle or exit
                let (mu, cv) = watcher_ctrl();
                if let Ok(g) = mu.lock() {
                    if !g.run {
                        break;
                    }
                    let _ = cv.wait_timeout(g, Duration::from_millis(1200));
                }
            }

            if let Some(m) = cached_mgr.take() {
                com_release(m);
            }
            if co_owned {
                CoUninitialize();
            }
        });
    if spawned.is_err() {
        let (mu, _) = watcher_ctrl();
        if let Ok(mut g) = mu.lock() {
            g.run = false;
        }
    }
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

unsafe fn winrt_bool_result(op: *mut c_void) -> bool {
    if !winrt_wait_async(op, 260) {
        return false;
    }
    let ovtbl = *(op as *const *const usize);
    let get_res: unsafe extern "system" fn(*mut c_void, *mut u8) -> i32 =
        std::mem::transmute(*ovtbl.add(8));
    let mut res: u8 = 0;
    get_res(op, &mut res) >= 0 && res != 0
}

unsafe fn try_seek_session(session: *mut c_void, target_ticks: i64) -> bool {
    let svtbl = *(session as *const *const usize);
    // Slot 24: TryChangePlaybackPositionAsync(int64 requestedPlaybackPosition, IAsyncOperation<bool>**)
    let seek_fn: unsafe extern "system" fn(*mut c_void, i64, *mut *mut c_void) -> i32 =
        std::mem::transmute(*svtbl.add(24));
    let mut op: *mut c_void = null_mut();
    let mut ok = false;
    if seek_fn(session, target_ticks, &mut op) >= 0 && !op.is_null() {
        ok = winrt_bool_result(op);
        com_release(op);
    }
    ok
}

/// Triggers Prev / Play-Pause / Next / Exact Seek directly via WinRT SMTC.
/// On standalone YouTube videos where Prev/Next has no queue track (`GetResults == false`),
/// Prev gracefully jumps back 10s (or to 0:00) and Next jumps forward 10s so both buttons ALWAYS work!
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
                match action {
                    MediaAction::SeekMs(pos_ms) => {
                        // Read start_ticks so relative seeking is exact
                        let mut st = 0i64;
                        let get_tl: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                            std::mem::transmute(*svtbl.add(8));
                        let mut tl: *mut c_void = null_mut();
                        if get_tl(session, &mut tl) >= 0 && !tl.is_null() {
                            let tvtbl = *(tl as *const *const usize);
                            let get_start: unsafe extern "system" fn(*mut c_void, *mut i64) -> i32 =
                                std::mem::transmute(*tvtbl.add(6));
                            let _ = get_start(tl, &mut st);
                            com_release(tl);
                        }
                        handled = try_seek_session(
                            session,
                            st.saturating_add((pos_ms as i64).saturating_mul(10_000)),
                        );
                    }
                    MediaAction::Next | MediaAction::Prev | MediaAction::TogglePlayPause => {
                        let slot = match action {
                            MediaAction::Next => 16,
                            MediaAction::Prev => 17,
                            MediaAction::TogglePlayPause => 20,
                            MediaAction::SeekMs(_) => 20,
                        };
                        let act_fn: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                            std::mem::transmute(*svtbl.add(slot));
                        let mut op: *mut c_void = null_mut();
                        if act_fn(session, &mut op) >= 0 && !op.is_null() {
                            handled = winrt_bool_result(op);
                            com_release(op);
                        }

                        // If Prev/Next returned false (e.g., standalone YouTube video with no playlist track),
                        // seek -10s / +10s directly on the already-open session so both buttons ALWAYS respond!
                        if !handled && matches!(action, MediaAction::Prev | MediaAction::Next) {
                            let mut snap = MediaSnapshot::default();
                            read_session_playback_and_timeline(session, &mut snap);
                            if snap.duration_ms > 0 {
                                let cur_ms = snap.live_position_ms();
                                let new_ms = if action == MediaAction::Prev {
                                    cur_ms.saturating_sub(10_000)
                                } else {
                                    let ceiling = snap.duration_ms.saturating_sub(1000).max(cur_ms).min(snap.duration_ms);
                                    cur_ms.saturating_add(10_000).min(ceiling)
                                };
                                handled = try_seek_session(
                                    session,
                                    snap.start_ticks
                                        .saturating_add((new_ms as i64).saturating_mul(10_000)),
                                );
                            }
                        }
                    }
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
            match action {
                MediaAction::Next => send_media_vk(0xB0),            // VK_MEDIA_NEXT_TRACK
                MediaAction::Prev => send_media_vk(0xB1),            // VK_MEDIA_PREV_TRACK
                MediaAction::TogglePlayPause => send_media_vk(0xB3), // VK_MEDIA_PLAY_PAUSE
                MediaAction::SeekMs(_) => {}
            }
        }
    }
}
