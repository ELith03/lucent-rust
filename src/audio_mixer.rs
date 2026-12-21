//! Pure-Rust WASAPI Audio Output Switcher, Per-App Volume Mixer, and Microphone Mute.
//! Zero extra crates, zero background threads — queried strictly on-demand while Quick Controls
//! Audio sub-page is open.

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{CloseHandle, MAX_PATH};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};

#[link(name = "ole32")]
extern "system" {
    fn PropVariantClear(pvar: *mut PropVariantRaw) -> i32;
}

const CLSID_MM_DEVICE_ENUMERATOR: GUID = GUID::from_u128(0xbcde0395_e52f_467c_8e3d_c4579291692e);
const IID_IMM_DEVICE_ENUMERATOR: GUID = GUID::from_u128(0xa95664d2_9614_4f35_a746_de8db63617e6);
const IID_IAUDIO_ENDPOINT_VOLUME: GUID = GUID::from_u128(0x5cdf2c82_841e_4546_9722_0cf74078229a);
const IID_IAUDIO_SESSION_MANAGER2: GUID = GUID::from_u128(0x77aa99a0_1bd6_484f_8bc7_2c654c9a9b6f);
const IID_IAUDIO_SESSION_CONTROL2: GUID = GUID::from_u128(0xbfb7ff88_7239_4fc9_8fa2_07c950be9c6d);
const IID_ISIMPLE_AUDIO_VOLUME: GUID = GUID::from_u128(0x87ce5498_68d6_44e5_9215_6da47ef883d8);
const CLSID_POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
const IID_IPOLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
const IID_IPOLICY_CONFIG_VISTA: GUID = GUID::from_u128(0x568b9108_44bf_40b4_9006_86afe5b5a620);

const DEVICE_STATE_ACTIVE: u32 = 0x0000_0001;
const STGM_READ: u32 = 0x0000_0000;
const VT_LPWSTR: u16 = 31;

#[repr(C)]
struct PropertyKey {
    fmtid: GUID,
    pid: u32,
}

const PKEY_DEVICE_FRIENDLY_NAME: PropertyKey = PropertyKey {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};

#[repr(C)]
struct PropVariantRaw {
    vt: u16,
    r1: u16,
    r2: u16,
    r3: u16,
    ptr: *mut u16,
    pad: usize,
}

#[derive(Clone, Debug)]
pub struct AudioOutputDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Clone, Debug)]
pub struct AppAudioSession {
    pub pid: u32,
    pub name: String,
    pub volume_pct: u32, // 0..=100
    pub muted: bool,
    pub active: bool,
}

#[derive(Clone, Debug, Default)]
pub struct AudioMixerSnapshot {
    pub outputs: Vec<AudioOutputDevice>,
    pub apps: Vec<AppAudioSession>,
    pub mic_available: bool,
    pub mic_muted: bool,
}

/// Ultra-lightweight live dock indicators (polled at 1 Hz only while dock is visible):
/// - `playing_exe_stems`: lowercase `.exe` stems currently outputting sound (e.g. `"chrome"`, `"spotify"`)
/// - `muted_exe_stems`: lowercase `.exe` stems currently muted in WASAPI
/// - `mic_active_app`: friendly name of any app actively capturing from the microphone (macOS-style orange dot!)
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DockAudioIndicators {
    pub playing_exe_stems: Vec<String>,
    pub muted_exe_stems: Vec<String>,
    pub mic_active_app: Option<String>,
    pub mic_muted: bool,
}

pub fn exe_stem_lower_from_path(path: &str) -> String {
    let trimmed = path.trim().trim_matches('"');
    let first = if trimmed.starts_with('"') {
        trimmed
    } else {
        trimmed.split(" --").next().unwrap_or(trimmed).trim()
    };
    let file = first.rsplit(['\\', '/']).next().unwrap_or(first);
    let stem = file
        .strip_suffix(".exe")
        .or_else(|| file.strip_suffix(".EXE"))
        .unwrap_or(file);
    stem.to_ascii_lowercase()
}

fn exe_stem_lower_from_pid(pid: u32) -> Option<String> {
    if pid <= 4 {
        return None;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = [0u16; MAX_PATH as usize * 2];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) != 0;
        CloseHandle(h);
        if !ok || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        let stem = exe_stem_lower_from_path(&full);
        if stem.is_empty() {
            None
        } else {
            Some(stem)
        }
    }
}

unsafe fn com_release(ptr: *mut c_void) {
    if !ptr.is_null() {
        let vt = *(ptr as *const *const usize);
        let release: unsafe extern "system" fn(*mut c_void) -> u32 =
            std::mem::transmute(*vt.add(2));
        release(ptr);
    }
}

unsafe fn pwstr_to_string(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while len < 512 && *ptr.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
}

unsafe fn device_id(dev: *mut c_void) -> Option<String> {
    let vt = *(dev as *const *const usize);
    let get_id: unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32 =
        std::mem::transmute(*vt.add(5));
    let mut raw: *mut u16 = null_mut();
    if get_id(dev, &mut raw) >= 0 && !raw.is_null() {
        let s = pwstr_to_string(raw);
        CoTaskMemFree(raw as *const c_void);
        if !s.is_empty() {
            return Some(s);
        }
    }
    None
}

unsafe fn device_friendly_name(dev: *mut c_void) -> Option<String> {
    let vt = *(dev as *const *const usize);
    let open_store: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
        std::mem::transmute(*vt.add(4));
    let mut store: *mut c_void = null_mut();
    if open_store(dev, STGM_READ, &mut store) < 0 || store.is_null() {
        return None;
    }
    let sv = *(store as *const *const usize);
    let get_val: unsafe extern "system" fn(*mut c_void, *const PropertyKey, *mut PropVariantRaw) -> i32 =
        std::mem::transmute(*sv.add(5));
    let mut pv: PropVariantRaw = std::mem::zeroed();
    let res = if get_val(store, &PKEY_DEVICE_FRIENDLY_NAME, &mut pv) >= 0 {
        let name = if pv.vt == VT_LPWSTR && !pv.ptr.is_null() {
            let s = pwstr_to_string(pv.ptr);
            if s.is_empty() { None } else { Some(s) }
        } else {
            None
        };
        PropVariantClear(&mut pv);
        name
    } else {
        None
    };
    com_release(store);
    res
}

fn friendly_exe_from_pid(pid: u32) -> String {
    if pid == 0 {
        return "System Sounds".to_string();
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return format!("App ({})", pid);
        }
        let mut buf = [0u16; MAX_PATH as usize * 2];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) != 0;
        CloseHandle(h);
        if !ok || len == 0 {
            return format!("App ({})", pid);
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        let file = full.rsplit(['\\', '/']).next().unwrap_or(&full);
        let stem = file
            .strip_suffix(".exe")
            .or_else(|| file.strip_suffix(".EXE"))
            .unwrap_or(file);
        match stem.to_ascii_lowercase().as_str() {
            "chrome" => "Google Chrome".to_string(),
            "msedge" => "Microsoft Edge".to_string(),
            "brave" => "Brave Browser".to_string(),
            "firefox" => "Firefox".to_string(),
            "spotify" => "Spotify".to_string(),
            "discord" => "Discord".to_string(),
            "telegram" => "Telegram".to_string(),
            "whatsapp" => "WhatsApp".to_string(),
            "vlc" => "VLC Media Player".to_string(),
            "steam" | "steamwebhelper" => "Steam".to_string(),
            "antigravity" => "Antigravity".to_string(),
            "code" => "VS Code".to_string(),
            "ms-teams" | "teams" => "Microsoft Teams".to_string(),
            "zoom" => "Zoom".to_string(),
            "obs64" => "OBS Studio".to_string(),
            _ => {
                let mut cs = stem.chars();
                match cs.next() {
                    Some(c) => format!("{}{}", c.to_uppercase(), cs.as_str()),
                    None => format!("App ({})", pid),
                }
            }
        }
    }
}

/// Reads active audio output devices, per-app volume sessions, and default microphone mute state.
pub fn read_audio_mixer_snapshot() -> AudioMixerSnapshot {
    let mut snap = AudioMixerSnapshot::default();
    unsafe {
        let hr_init = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let did_init = hr_init == 0 || hr_init == 1;

        let mut enumerator: *mut c_void = null_mut();
        if CoCreateInstance(
            &CLSID_MM_DEVICE_ENUMERATOR,
            null_mut(),
            CLSCTX_ALL,
            &IID_IMM_DEVICE_ENUMERATOR,
            &mut enumerator,
        ) >= 0
            && !enumerator.is_null()
        {
            let ev = *(enumerator as *const *const usize);
            let enum_eps: unsafe extern "system" fn(
                *mut c_void,
                i32,
                u32,
                *mut *mut c_void,
            ) -> i32 = std::mem::transmute(*ev.add(3));
            let get_default: unsafe extern "system" fn(
                *mut c_void,
                i32,
                i32,
                *mut *mut c_void,
            ) -> i32 = std::mem::transmute(*ev.add(4));

            // 1. Default playback endpoint ID + per-app audio sessions
            let mut default_id = String::new();
            let mut def_render: *mut c_void = null_mut();
            if get_default(enumerator, 0 /* eRender */, 0 /* eConsole */, &mut def_render) >= 0
                && !def_render.is_null()
            {
                if let Some(id) = device_id(def_render) {
                    default_id = id;
                }
                // Enumerate per-app audio sessions on default render device
                let dv = *(def_render as *const *const usize);
                let activate: unsafe extern "system" fn(
                    *mut c_void,
                    *const GUID,
                    u32,
                    *mut c_void,
                    *mut *mut c_void,
                ) -> i32 = std::mem::transmute(*dv.add(3));
                let mut mgr: *mut c_void = null_mut();
                if activate(
                    def_render,
                    &IID_IAUDIO_SESSION_MANAGER2,
                    CLSCTX_ALL,
                    null_mut(),
                    &mut mgr,
                ) >= 0
                    && !mgr.is_null()
                {
                    let mv = *(mgr as *const *const usize);
                    let get_enum: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                        std::mem::transmute(*mv.add(5));
                    let mut sess_enum: *mut c_void = null_mut();
                    if get_enum(mgr, &mut sess_enum) >= 0 && !sess_enum.is_null() {
                        let sv = *(sess_enum as *const *const usize);
                        let get_count: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 =
                            std::mem::transmute(*sv.add(3));
                        let get_sess: unsafe extern "system" fn(
                            *mut c_void,
                            i32,
                            *mut *mut c_void,
                        ) -> i32 = std::mem::transmute(*sv.add(4));
                        let mut count = 0i32;
                        let mut by_pid: HashMap<u32, AppAudioSession> = HashMap::new();
                        if get_count(sess_enum, &mut count) >= 0 {
                            for i in 0..count.min(64) {
                                let mut ctrl: *mut c_void = null_mut();
                                if get_sess(sess_enum, i, &mut ctrl) >= 0 && !ctrl.is_null() {
                                    let cv = *(ctrl as *const *const usize);
                                    let get_state: unsafe extern "system" fn(
                                        *mut c_void,
                                        *mut i32,
                                    ) -> i32 = std::mem::transmute(*cv.add(3));
                                    let mut state = 0i32;
                                    let _ = get_state(ctrl, &mut state);
                                    // Skip expired sessions (state == 2)
                                    if state != 2 {
                                        let qi: unsafe extern "system" fn(
                                            *mut c_void,
                                            *const GUID,
                                            *mut *mut c_void,
                                        ) -> i32 = std::mem::transmute(*cv.add(0));
                                        let mut ctrl2: *mut c_void = null_mut();
                                        let mut simp: *mut c_void = null_mut();
                                        if qi(ctrl, &IID_IAUDIO_SESSION_CONTROL2, &mut ctrl2) >= 0
                                            && !ctrl2.is_null()
                                            && qi(ctrl, &IID_ISIMPLE_AUDIO_VOLUME, &mut simp) >= 0
                                            && !simp.is_null()
                                        {
                                            let c2v = *(ctrl2 as *const *const usize);
                                            let get_pid: unsafe extern "system" fn(
                                                *mut c_void,
                                                *mut u32,
                                            ) -> i32 = std::mem::transmute(*c2v.add(14));
                                            let is_sys: unsafe extern "system" fn(*mut c_void) -> i32 =
                                                std::mem::transmute(*c2v.add(15));
                                            let mut pid = 0u32;
                                            let sys_session = is_sys(ctrl2) == 0;
                                            if !sys_session && get_pid(ctrl2, &mut pid) >= 0 && pid > 4 {
                                                let sav = *(simp as *const *const usize);
                                                let get_vol: unsafe extern "system" fn(
                                                    *mut c_void,
                                                    *mut f32,
                                                ) -> i32 = std::mem::transmute(*sav.add(4));
                                                let get_mute: unsafe extern "system" fn(
                                                    *mut c_void,
                                                    *mut i32,
                                                ) -> i32 = std::mem::transmute(*sav.add(6));
                                                let mut vol = 1.0f32;
                                                let mut muted = 0i32;
                                                if get_vol(simp, &mut vol) >= 0 {
                                                    let _ = get_mute(simp, &mut muted);
                                                    let pct = (vol.clamp(0.0, 1.0) * 100.0).round() as u32;
                                                    let active = state == 1;
                                                    by_pid
                                                        .entry(pid)
                                                        .and_modify(|e| {
                                                            e.active |= active;
                                                            if active {
                                                                e.volume_pct = pct;
                                                                e.muted = muted != 0;
                                                            }
                                                        })
                                                        .or_insert_with(|| AppAudioSession {
                                                            pid,
                                                            name: friendly_exe_from_pid(pid),
                                                            volume_pct: pct,
                                                            muted: muted != 0,
                                                            active,
                                                        });
                                                }
                                            }
                                        }
                                        com_release(simp);
                                        com_release(ctrl2);
                                    }
                                    com_release(ctrl);
                                }
                            }
                        }
                        let mut apps: Vec<AppAudioSession> = by_pid.into_values().collect();
                        apps.sort_by(|a, b| {
                            b.active
                                .cmp(&a.active)
                                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                        });
                        snap.apps = apps;
                        com_release(sess_enum);
                    }
                    com_release(mgr);
                }
                com_release(def_render);
            }

            // 2. Active playback endpoints list
            let mut col: *mut c_void = null_mut();
            if enum_eps(enumerator, 0 /* eRender */, DEVICE_STATE_ACTIVE, &mut col) >= 0
                && !col.is_null()
            {
                let cv = *(col as *const *const usize);
                let get_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32 =
                    std::mem::transmute(*cv.add(3));
                let get_item: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
                    std::mem::transmute(*cv.add(4));
                let mut count = 0u32;
                if get_count(col, &mut count) >= 0 {
                    for i in 0..count.min(16) {
                        let mut dev: *mut c_void = null_mut();
                        if get_item(col, i, &mut dev) >= 0 && !dev.is_null() {
                            if let Some(id) = device_id(dev) {
                                let name = device_friendly_name(dev)
                                    .unwrap_or_else(|| "Audio Output".to_string());
                                let is_default = id == default_id;
                                snap.outputs.push(AudioOutputDevice {
                                    id,
                                    name,
                                    is_default,
                                });
                            }
                            com_release(dev);
                        }
                    }
                }
                com_release(col);
            }
            snap.outputs.sort_by(|a, b| {
                b.is_default
                    .cmp(&a.is_default)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });

            // 3. Default microphone mute state
            let mut def_cap: *mut c_void = null_mut();
            if get_default(enumerator, 1 /* eCapture */, 0 /* eConsole */, &mut def_cap) >= 0
                && !def_cap.is_null()
            {
                let dv = *(def_cap as *const *const usize);
                let activate: unsafe extern "system" fn(
                    *mut c_void,
                    *const GUID,
                    u32,
                    *mut c_void,
                    *mut *mut c_void,
                ) -> i32 = std::mem::transmute(*dv.add(3));
                let mut epv: *mut c_void = null_mut();
                if activate(def_cap, &IID_IAUDIO_ENDPOINT_VOLUME, CLSCTX_ALL, null_mut(), &mut epv)
                    >= 0
                    && !epv.is_null()
                {
                    let ev2 = *(epv as *const *const usize);
                    let get_mute: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 =
                        std::mem::transmute(*ev2.add(15));
                    let mut m = 0i32;
                    if get_mute(epv, &mut m) >= 0 {
                        snap.mic_available = true;
                        snap.mic_muted = m != 0;
                    }
                    com_release(epv);
                }
                com_release(def_cap);
            }

            com_release(enumerator);
        }

        if did_init {
            CoUninitialize();
        }
    }
    snap
}

/// Switches the system default audio playback endpoint across Console, Multimedia & Communications roles.
pub fn set_default_output_device(device_id: &str) -> bool {
    if device_id.is_empty() {
        return false;
    }
    let wide_id: Vec<u16> = device_id.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let hr_init = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let did_init = hr_init == 0 || hr_init == 1;

        let mut ok = false;
        let mut cfg: *mut c_void = null_mut();
        if CoCreateInstance(
            &CLSID_POLICY_CONFIG_CLIENT,
            null_mut(),
            CLSCTX_ALL,
            &IID_IPOLICY_CONFIG,
            &mut cfg,
        ) >= 0
            && !cfg.is_null()
        {
            let vt = *(cfg as *const *const usize);
            let set_def: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32 =
                std::mem::transmute(*vt.add(13));
            let r0 = set_def(cfg, wide_id.as_ptr(), 0); // eConsole
            let _ = set_def(cfg, wide_id.as_ptr(), 1); // eMultimedia
            let _ = set_def(cfg, wide_id.as_ptr(), 2); // eCommunications
            ok = r0 >= 0;
            com_release(cfg);
        } else if CoCreateInstance(
            &CLSID_POLICY_CONFIG_CLIENT,
            null_mut(),
            CLSCTX_ALL,
            &IID_IPOLICY_CONFIG_VISTA,
            &mut cfg,
        ) >= 0
            && !cfg.is_null()
        {
            let vt = *(cfg as *const *const usize);
            let set_def: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32 =
                std::mem::transmute(*vt.add(12));
            let r0 = set_def(cfg, wide_id.as_ptr(), 0);
            let _ = set_def(cfg, wide_id.as_ptr(), 1);
            let _ = set_def(cfg, wide_id.as_ptr(), 2);
            ok = r0 >= 0;
            com_release(cfg);
        }

        if did_init {
            CoUninitialize();
        }
        ok
    }
}

/// Adjusts a specific application's WASAPI volume (0..=100) or mute flag on the default output device.
pub fn set_app_audio(pid: u32, volume_pct: Option<u32>, muted: Option<bool>) -> bool {
    if pid <= 4 {
        return false;
    }
    unsafe {
        let hr_init = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let did_init = hr_init == 0 || hr_init == 1;
        let mut changed = false;

        let mut enumerator: *mut c_void = null_mut();
        if CoCreateInstance(
            &CLSID_MM_DEVICE_ENUMERATOR,
            null_mut(),
            CLSCTX_ALL,
            &IID_IMM_DEVICE_ENUMERATOR,
            &mut enumerator,
        ) >= 0
            && !enumerator.is_null()
        {
            let ev = *(enumerator as *const *const usize);
            let get_default: unsafe extern "system" fn(
                *mut c_void,
                i32,
                i32,
                *mut *mut c_void,
            ) -> i32 = std::mem::transmute(*ev.add(4));
            let mut def_render: *mut c_void = null_mut();
            if get_default(enumerator, 0, 0, &mut def_render) >= 0 && !def_render.is_null() {
                let dv = *(def_render as *const *const usize);
                let activate: unsafe extern "system" fn(
                    *mut c_void,
                    *const GUID,
                    u32,
                    *mut c_void,
                    *mut *mut c_void,
                ) -> i32 = std::mem::transmute(*dv.add(3));
                let mut mgr: *mut c_void = null_mut();
                if activate(
                    def_render,
                    &IID_IAUDIO_SESSION_MANAGER2,
                    CLSCTX_ALL,
                    null_mut(),
                    &mut mgr,
                ) >= 0
                    && !mgr.is_null()
                {
                    let mv = *(mgr as *const *const usize);
                    let get_enum: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                        std::mem::transmute(*mv.add(5));
                    let mut sess_enum: *mut c_void = null_mut();
                    if get_enum(mgr, &mut sess_enum) >= 0 && !sess_enum.is_null() {
                        let sv = *(sess_enum as *const *const usize);
                        let get_count: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 =
                            std::mem::transmute(*sv.add(3));
                        let get_sess: unsafe extern "system" fn(
                            *mut c_void,
                            i32,
                            *mut *mut c_void,
                        ) -> i32 = std::mem::transmute(*sv.add(4));
                        let mut count = 0i32;
                        if get_count(sess_enum, &mut count) >= 0 {
                            for i in 0..count.min(64) {
                                let mut ctrl: *mut c_void = null_mut();
                                if get_sess(sess_enum, i, &mut ctrl) >= 0 && !ctrl.is_null() {
                                    let cv = *(ctrl as *const *const usize);
                                    let qi: unsafe extern "system" fn(
                                        *mut c_void,
                                        *const GUID,
                                        *mut *mut c_void,
                                    ) -> i32 = std::mem::transmute(*cv.add(0));
                                    let mut ctrl2: *mut c_void = null_mut();
                                    let mut simp: *mut c_void = null_mut();
                                    if qi(ctrl, &IID_IAUDIO_SESSION_CONTROL2, &mut ctrl2) >= 0
                                        && !ctrl2.is_null()
                                        && qi(ctrl, &IID_ISIMPLE_AUDIO_VOLUME, &mut simp) >= 0
                                        && !simp.is_null()
                                    {
                                        let c2v = *(ctrl2 as *const *const usize);
                                        let get_pid: unsafe extern "system" fn(
                                            *mut c_void,
                                            *mut u32,
                                        ) -> i32 = std::mem::transmute(*c2v.add(14));
                                        let mut spid = 0u32;
                                        if get_pid(ctrl2, &mut spid) >= 0 && spid == pid {
                                            let sav = *(simp as *const *const usize);
                                            if let Some(pct) = volume_pct {
                                                let set_vol: unsafe extern "system" fn(
                                                    *mut c_void,
                                                    f32,
                                                    *const GUID,
                                                ) -> i32 = std::mem::transmute(*sav.add(3));
                                                let lv = (pct.min(100) as f32) / 100.0;
                                                if set_vol(simp, lv, null()) >= 0 {
                                                    changed = true;
                                                }
                                            }
                                            if let Some(m) = muted {
                                                let set_mute: unsafe extern "system" fn(
                                                    *mut c_void,
                                                    i32,
                                                    *const GUID,
                                                ) -> i32 = std::mem::transmute(*sav.add(5));
                                                if set_mute(simp, if m { 1 } else { 0 }, null()) >= 0
                                                {
                                                    changed = true;
                                                }
                                            }
                                        }
                                    }
                                    com_release(simp);
                                    com_release(ctrl2);
                                    com_release(ctrl);
                                }
                            }
                        }
                        com_release(sess_enum);
                    }
                    com_release(mgr);
                }
                com_release(def_render);
            }
            com_release(enumerator);
        }

        if did_init {
            CoUninitialize();
        }
        changed
    }
}

/// Toggles mute on the default microphone (`eCapture`, `eConsole`), returning `Some(new_muted)`.
pub fn toggle_mic_mute() -> Option<bool> {
    unsafe {
        let hr_init = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let did_init = hr_init == 0 || hr_init == 1;
        let mut result = None;

        let mut enumerator: *mut c_void = null_mut();
        if CoCreateInstance(
            &CLSID_MM_DEVICE_ENUMERATOR,
            null_mut(),
            CLSCTX_ALL,
            &IID_IMM_DEVICE_ENUMERATOR,
            &mut enumerator,
        ) >= 0
            && !enumerator.is_null()
        {
            let ev = *(enumerator as *const *const usize);
            let get_default: unsafe extern "system" fn(
                *mut c_void,
                i32,
                i32,
                *mut *mut c_void,
            ) -> i32 = std::mem::transmute(*ev.add(4));
            let mut def_cap: *mut c_void = null_mut();
            if get_default(enumerator, 1 /* eCapture */, 0, &mut def_cap) >= 0
                && !def_cap.is_null()
            {
                let dv = *(def_cap as *const *const usize);
                let activate: unsafe extern "system" fn(
                    *mut c_void,
                    *const GUID,
                    u32,
                    *mut c_void,
                    *mut *mut c_void,
                ) -> i32 = std::mem::transmute(*dv.add(3));
                let mut epv: *mut c_void = null_mut();
                if activate(def_cap, &IID_IAUDIO_ENDPOINT_VOLUME, CLSCTX_ALL, null_mut(), &mut epv)
                    >= 0
                    && !epv.is_null()
                {
                    let ev2 = *(epv as *const *const usize);
                    let set_mute: unsafe extern "system" fn(*mut c_void, i32, *const GUID) -> i32 =
                        std::mem::transmute(*ev2.add(14));
                    let get_mute: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 =
                        std::mem::transmute(*ev2.add(15));
                    let mut m = 0i32;
                    if get_mute(epv, &mut m) >= 0 {
                        let next = m == 0;
                        if set_mute(epv, if next { 1 } else { 0 }, null()) >= 0 {
                            result = Some(next);
                        }
                    }
                    com_release(epv);
                }
                com_release(def_cap);
            }
            com_release(enumerator);
        }

        if did_init {
            CoUninitialize();
        }
        result
    }
}

/// Reads live per-app playing/muted audio stems (`eRender`) and active microphone capture (`eCapture`)
/// for subtle dock indicators. Fast single-pass WASAPI enumeration; safe to poll at 1 Hz when dock is visible.
pub fn read_dock_audio_indicators() -> DockAudioIndicators {
    let mut out = DockAudioIndicators::default();
    unsafe {
        let hr_init = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let did_init = hr_init == 0 || hr_init == 1;

        let mut enumerator: *mut c_void = null_mut();
        if CoCreateInstance(
            &CLSID_MM_DEVICE_ENUMERATOR,
            null_mut(),
            CLSCTX_ALL,
            &IID_IMM_DEVICE_ENUMERATOR,
            &mut enumerator,
        ) >= 0
            && !enumerator.is_null()
        {
            let ev = *(enumerator as *const *const usize);
            let get_default: unsafe extern "system" fn(
                *mut c_void,
                i32,
                i32,
                *mut *mut c_void,
            ) -> i32 = std::mem::transmute(*ev.add(4));

            // 1. Default playback endpoint -> active playing / muted apps
            let mut def_render: *mut c_void = null_mut();
            if get_default(enumerator, 0 /* eRender */, 0 /* eConsole */, &mut def_render) >= 0
                && !def_render.is_null()
            {
                let dv = *(def_render as *const *const usize);
                let activate: unsafe extern "system" fn(
                    *mut c_void,
                    *const GUID,
                    u32,
                    *mut c_void,
                    *mut *mut c_void,
                ) -> i32 = std::mem::transmute(*dv.add(3));
                let mut mgr: *mut c_void = null_mut();
                if activate(def_render, &IID_IAUDIO_SESSION_MANAGER2, CLSCTX_ALL, null_mut(), &mut mgr)
                    >= 0
                    && !mgr.is_null()
                {
                    let mv = *(mgr as *const *const usize);
                    let get_enum: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                        std::mem::transmute(*mv.add(5));
                    let mut sess_enum: *mut c_void = null_mut();
                    if get_enum(mgr, &mut sess_enum) >= 0 && !sess_enum.is_null() {
                        let sv = *(sess_enum as *const *const usize);
                        let get_count: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 =
                            std::mem::transmute(*sv.add(3));
                        let get_sess: unsafe extern "system" fn(
                            *mut c_void,
                            i32,
                            *mut *mut c_void,
                        ) -> i32 = std::mem::transmute(*sv.add(4));
                        let mut count = 0i32;
                        if get_count(sess_enum, &mut count) >= 0 {
                            for i in 0..count.min(64) {
                                let mut ctrl: *mut c_void = null_mut();
                                if get_sess(sess_enum, i, &mut ctrl) >= 0 && !ctrl.is_null() {
                                    let cv = *(ctrl as *const *const usize);
                                    let get_state: unsafe extern "system" fn(
                                        *mut c_void,
                                        *mut i32,
                                    ) -> i32 = std::mem::transmute(*cv.add(3));
                                    let mut state = 0i32;
                                    let _ = get_state(ctrl, &mut state);
                                    if state != 2 {
                                        let qi: unsafe extern "system" fn(
                                            *mut c_void,
                                            *const GUID,
                                            *mut *mut c_void,
                                        ) -> i32 = std::mem::transmute(*cv.add(0));
                                        let mut ctrl2: *mut c_void = null_mut();
                                        let mut simp: *mut c_void = null_mut();
                                        if qi(ctrl, &IID_IAUDIO_SESSION_CONTROL2, &mut ctrl2) >= 0
                                            && !ctrl2.is_null()
                                            && qi(ctrl, &IID_ISIMPLE_AUDIO_VOLUME, &mut simp) >= 0
                                            && !simp.is_null()
                                        {
                                            let c2v = *(ctrl2 as *const *const usize);
                                            let get_pid: unsafe extern "system" fn(
                                                *mut c_void,
                                                *mut u32,
                                            ) -> i32 = std::mem::transmute(*c2v.add(14));
                                            let is_sys: unsafe extern "system" fn(*mut c_void) -> i32 =
                                                std::mem::transmute(*c2v.add(15));
                                            let mut pid = 0u32;
                                            if is_sys(ctrl2) != 0 && get_pid(ctrl2, &mut pid) >= 0 && pid > 4 {
                                                let sav = *(simp as *const *const usize);
                                                let get_mute: unsafe extern "system" fn(
                                                    *mut c_void,
                                                    *mut i32,
                                                ) -> i32 = std::mem::transmute(*sav.add(6));
                                                let mut muted = 0i32;
                                                let _ = get_mute(simp, &mut muted);
                                                let active = state == 1;
                                                if active || muted != 0 {
                                                    if let Some(stem) = exe_stem_lower_from_pid(pid) {
                                                        if active && !out.playing_exe_stems.contains(&stem) {
                                                            out.playing_exe_stems.push(stem.clone());
                                                        }
                                                        if muted != 0 && !out.muted_exe_stems.contains(&stem) {
                                                            out.muted_exe_stems.push(stem);
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        com_release(simp);
                                        com_release(ctrl2);
                                    }
                                    com_release(ctrl);
                                }
                            }
                        }
                        com_release(sess_enum);
                    }
                    com_release(mgr);
                }
                com_release(def_render);
            }

            // 2. Default capture endpoint (`eCapture`) -> detect live microphone use!
            let mut def_cap: *mut c_void = null_mut();
            if get_default(enumerator, 1 /* eCapture */, 0 /* eConsole */, &mut def_cap) >= 0
                && !def_cap.is_null()
            {
                let dv = *(def_cap as *const *const usize);
                let activate: unsafe extern "system" fn(
                    *mut c_void,
                    *const GUID,
                    u32,
                    *mut c_void,
                    *mut *mut c_void,
                ) -> i32 = std::mem::transmute(*dv.add(3));
                let mut epv: *mut c_void = null_mut();
                if activate(def_cap, &IID_IAUDIO_ENDPOINT_VOLUME, CLSCTX_ALL, null_mut(), &mut epv)
                    >= 0
                    && !epv.is_null()
                {
                    let ev2 = *(epv as *const *const usize);
                    let get_mute: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 =
                        std::mem::transmute(*ev2.add(15));
                    let mut m = 0i32;
                    if get_mute(epv, &mut m) >= 0 {
                        out.mic_muted = m != 0;
                    }
                    com_release(epv);
                }
                let mut mgr: *mut c_void = null_mut();
                if activate(def_cap, &IID_IAUDIO_SESSION_MANAGER2, CLSCTX_ALL, null_mut(), &mut mgr)
                    >= 0
                    && !mgr.is_null()
                {
                    let mv = *(mgr as *const *const usize);
                    let get_enum: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                        std::mem::transmute(*mv.add(5));
                    let mut sess_enum: *mut c_void = null_mut();
                    if get_enum(mgr, &mut sess_enum) >= 0 && !sess_enum.is_null() {
                        let sv = *(sess_enum as *const *const usize);
                        let get_count: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 =
                            std::mem::transmute(*sv.add(3));
                        let get_sess: unsafe extern "system" fn(
                            *mut c_void,
                            i32,
                            *mut *mut c_void,
                        ) -> i32 = std::mem::transmute(*sv.add(4));
                        let mut count = 0i32;
                        if get_count(sess_enum, &mut count) >= 0 {
                            for i in 0..count.min(32) {
                                let mut ctrl: *mut c_void = null_mut();
                                if get_sess(sess_enum, i, &mut ctrl) >= 0 && !ctrl.is_null() {
                                    let cv = *(ctrl as *const *const usize);
                                    let get_state: unsafe extern "system" fn(
                                        *mut c_void,
                                        *mut i32,
                                    ) -> i32 = std::mem::transmute(*cv.add(3));
                                    let mut state = 0i32;
                                    if get_state(ctrl, &mut state) >= 0 && state == 1 {
                                        let qi: unsafe extern "system" fn(
                                            *mut c_void,
                                            *const GUID,
                                            *mut *mut c_void,
                                        ) -> i32 = std::mem::transmute(*cv.add(0));
                                        let mut ctrl2: *mut c_void = null_mut();
                                        if qi(ctrl, &IID_IAUDIO_SESSION_CONTROL2, &mut ctrl2) >= 0
                                            && !ctrl2.is_null()
                                        {
                                            let c2v = *(ctrl2 as *const *const usize);
                                            let get_pid: unsafe extern "system" fn(
                                                *mut c_void,
                                                *mut u32,
                                            ) -> i32 = std::mem::transmute(*c2v.add(14));
                                            let is_sys: unsafe extern "system" fn(*mut c_void) -> i32 =
                                                std::mem::transmute(*c2v.add(15));
                                            let mut pid = 0u32;
                                            if is_sys(ctrl2) != 0 && get_pid(ctrl2, &mut pid) >= 0 && pid > 4 {
                                                out.mic_active_app = Some(friendly_exe_from_pid(pid));
                                            }
                                            com_release(ctrl2);
                                        }
                                    }
                                    com_release(ctrl);
                                    if out.mic_active_app.is_some() {
                                        break;
                                    }
                                }
                            }
                        }
                        com_release(sess_enum);
                    }
                    com_release(mgr);
                }
                com_release(def_cap);
            }
            com_release(enumerator);
        }

        if did_init {
            CoUninitialize();
        }
    }
    out.playing_exe_stems.sort();
    out.muted_exe_stems.sort();
    out
}

/// Toggles mute on all WASAPI render sessions belonging to processes matching `exe_stem` (lowercase).
/// Returns `Some(new_muted)` if at least one session was updated.
pub fn toggle_app_mute_by_exe(exe_stem: &str) -> Option<bool> {
    let target = exe_stem.trim().to_ascii_lowercase();
    if target.is_empty() {
        return None;
    }
    unsafe {
        let hr_init = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let did_init = hr_init == 0 || hr_init == 1;
        let mut new_muted: Option<bool> = None;

        let mut enumerator: *mut c_void = null_mut();
        if CoCreateInstance(
            &CLSID_MM_DEVICE_ENUMERATOR,
            null_mut(),
            CLSCTX_ALL,
            &IID_IMM_DEVICE_ENUMERATOR,
            &mut enumerator,
        ) >= 0
            && !enumerator.is_null()
        {
            let ev = *(enumerator as *const *const usize);
            let get_default: unsafe extern "system" fn(
                *mut c_void,
                i32,
                i32,
                *mut *mut c_void,
            ) -> i32 = std::mem::transmute(*ev.add(4));
            let mut def_render: *mut c_void = null_mut();
            if get_default(enumerator, 0, 0, &mut def_render) >= 0 && !def_render.is_null() {
                let dv = *(def_render as *const *const usize);
                let activate: unsafe extern "system" fn(
                    *mut c_void,
                    *const GUID,
                    u32,
                    *mut c_void,
                    *mut *mut c_void,
                ) -> i32 = std::mem::transmute(*dv.add(3));
                let mut mgr: *mut c_void = null_mut();
                if activate(def_render, &IID_IAUDIO_SESSION_MANAGER2, CLSCTX_ALL, null_mut(), &mut mgr)
                    >= 0
                    && !mgr.is_null()
                {
                    let mv = *(mgr as *const *const usize);
                    let get_enum: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                        std::mem::transmute(*mv.add(5));
                    let mut sess_enum: *mut c_void = null_mut();
                    if get_enum(mgr, &mut sess_enum) >= 0 && !sess_enum.is_null() {
                        let sv = *(sess_enum as *const *const usize);
                        let get_count: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 =
                            std::mem::transmute(*sv.add(3));
                        let get_sess: unsafe extern "system" fn(
                            *mut c_void,
                            i32,
                            *mut *mut c_void,
                        ) -> i32 = std::mem::transmute(*sv.add(4));
                        let mut count = 0i32;
                        if get_count(sess_enum, &mut count) >= 0 {
                            for i in 0..count.min(64) {
                                let mut ctrl: *mut c_void = null_mut();
                                if get_sess(sess_enum, i, &mut ctrl) >= 0 && !ctrl.is_null() {
                                    let cv = *(ctrl as *const *const usize);
                                    let qi: unsafe extern "system" fn(
                                        *mut c_void,
                                        *const GUID,
                                        *mut *mut c_void,
                                    ) -> i32 = std::mem::transmute(*cv.add(0));
                                    let mut ctrl2: *mut c_void = null_mut();
                                    let mut simp: *mut c_void = null_mut();
                                    if qi(ctrl, &IID_IAUDIO_SESSION_CONTROL2, &mut ctrl2) >= 0
                                        && !ctrl2.is_null()
                                        && qi(ctrl, &IID_ISIMPLE_AUDIO_VOLUME, &mut simp) >= 0
                                        && !simp.is_null()
                                    {
                                        let c2v = *(ctrl2 as *const *const usize);
                                        let get_pid: unsafe extern "system" fn(
                                            *mut c_void,
                                            *mut u32,
                                        ) -> i32 = std::mem::transmute(*c2v.add(14));
                                        let mut pid = 0u32;
                                        if get_pid(ctrl2, &mut pid) >= 0 {
                                            if exe_stem_lower_from_pid(pid).as_deref() == Some(target.as_str()) {
                                                let sav = *(simp as *const *const usize);
                                                let set_mute: unsafe extern "system" fn(
                                                    *mut c_void,
                                                    i32,
                                                    *const GUID,
                                                ) -> i32 = std::mem::transmute(*sav.add(5));
                                                let get_mute: unsafe extern "system" fn(
                                                    *mut c_void,
                                                    *mut i32,
                                                ) -> i32 = std::mem::transmute(*sav.add(6));
                                                let next = match new_muted {
                                                    Some(v) => v,
                                                    None => {
                                                        let mut cur = 0i32;
                                                        let _ = get_mute(simp, &mut cur);
                                                        cur == 0
                                                    }
                                                };
                                                if set_mute(simp, if next { 1 } else { 0 }, null()) >= 0 {
                                                    new_muted = Some(next);
                                                }
                                            }
                                        }
                                    }
                                    com_release(simp);
                                    com_release(ctrl2);
                                    com_release(ctrl);
                                }
                            }
                        }
                        com_release(sess_enum);
                    }
                    com_release(mgr);
                }
                com_release(def_render);
            }
            com_release(enumerator);
        }

        if did_init {
            CoUninitialize();
        }
        new_muted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_audio_outputs_safely() {
        let snap = read_audio_mixer_snapshot();
        // Should never panic; on a Windows desktop/laptop with audio, outputs list is readable.
        assert!(snap.outputs.len() <= 16);
        let ind = read_dock_audio_indicators();
        assert!(ind.playing_exe_stems.len() <= 64);
    }
}
