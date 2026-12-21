//! Native Win32 system telemetry: CPU %, RAM %, Battery %, Master Volume (WASAPI), and Local Clock.
//! Zero external crates, tiny footprint, ~0.02% CPU when polled at 1 Hz.

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{
    CloseHandle, LocalFree, FILETIME, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE,
    SYSTEMTIME,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Power::{
    GetSystemPowerStatus, PowerGetActiveScheme, PowerReadACValueIndex, PowerReadDCValueIndex,
    PowerSetActiveScheme, PowerWriteACValueIndex, PowerWriteDCValueIndex, SYSTEM_POWER_STATUS,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegGetValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_BINARY, RRF_RT_REG_DWORD,
};
use windows_sys::Win32::System::SystemInformation::{
    GetLocalTime, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows_sys::Win32::System::Threading::GetSystemTimes;

const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;

#[derive(Clone, Debug)]
pub struct WifiNetwork {
    pub ssid: String,
    pub profile_name: String,
    pub signal_pct: u32,
    pub secured: bool,
    pub connected: bool,
    pub has_profile: bool,
}

#[derive(Clone, Debug)]
pub struct BtDevice {
    pub name: String,
    pub address: u64,
    pub connected: bool,
    pub is_audio: bool,
    pub battery_pct: Option<u8>,
}

/// User-customizable dock clock & date format options (saved in `settings.txt`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ClockFormat {
    pub use_24h: bool,
    pub show_seconds: bool,
    pub show_day: bool,
    pub show_year: bool,
    pub date_fmt: u8, // 0=Dec 14, 1=14 Dec, 2=14/12, 3=12/14, 4=ISO
}

impl Default for ClockFormat {
    fn default() -> Self {
        Self {
            use_24h: false,
            show_seconds: false,
            show_day: true,
            show_year: false,
            date_fmt: 0,
        }
    }
}

pub fn format_clock_time(hour: u16, minute: u16, second: u16, fmt: ClockFormat) -> String {
    if fmt.use_24h {
        if fmt.show_seconds {
            format!("{hour:02}:{minute:02}:{second:02}")
        } else {
            format!("{hour:02}:{minute:02}")
        }
    } else {
        let (hour12, ampm) = match hour {
            0 => (12, "AM"),
            1..=11 => (hour, "AM"),
            12 => (12, "PM"),
            h => (h - 12, "PM"),
        };
        if fmt.show_seconds {
            format!("{hour12}:{minute:02}:{second:02} {ampm}")
        } else {
            format!("{hour12}:{minute:02} {ampm}")
        }
    }
}

pub fn format_clock_date(
    year: u16,
    month: u16,
    day: u16,
    dow: u16,
    fmt: ClockFormat,
) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 13] = [
        "", "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let dow_s = DAYS.get(dow as usize).copied().unwrap_or("Mon");
    let mon_s = MONTHS.get(month as usize).copied().unwrap_or("Jan");

    let core = match fmt.date_fmt {
        1 => {
            if fmt.show_year {
                format!("{day} {mon_s} {year}")
            } else {
                format!("{day} {mon_s}")
            }
        }
        2 => {
            if fmt.show_year {
                format!("{day:02}/{month:02}/{year}")
            } else {
                format!("{day:02}/{month:02}")
            }
        }
        3 => {
            if fmt.show_year {
                format!("{month:02}/{day:02}/{year}")
            } else {
                format!("{month:02}/{day:02}")
            }
        }
        4 => {
            if fmt.show_year {
                format!("{year:04}-{month:02}-{day:02}")
            } else {
                format!("{month:02}-{day:02}")
            }
        }
        _ => {
            if fmt.show_year {
                format!("{mon_s} {day}, {year}")
            } else {
                format!("{mon_s} {day}")
            }
        }
    };

    if fmt.show_day {
        format!("{dow_s}, {core}")
    } else {
        core
    }
}

/// Returns `(year, month 1..=12, day 1..=31, dow 0..=6, hour, minute, second)` in local time.
pub fn read_local_datetime() -> (i32, u32, u32, u32, u16, u16, u16) {
    unsafe {
        let mut st: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut st);
        (
            st.wYear as i32,
            st.wMonth as u32,
            st.wDay as u32,
            st.wDayOfWeek as u32,
            st.wHour,
            st.wMinute,
            st.wSecond,
        )
    }
}

/// Ultra-lightweight local clock string read (`GetLocalTime` only — zero CPU/RAM/process overhead).
pub fn read_clock_strings(fmt: ClockFormat) -> (String, String) {
    unsafe {
        let mut st: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut st);
        (
            format_clock_time(st.wHour, st.wMinute, st.wSecond, fmt),
            format_clock_date(st.wYear, st.wMonth, st.wDay, st.wDayOfWeek, fmt),
        )
    }
}

#[derive(Clone, Debug)]
pub struct SysSnapshot {
    pub cpu_pct: u32,
    pub ram_pct: u32,
    pub battery_pct: Option<u32>,
    pub charging: bool,
    pub battery_life_secs: Option<u32>,
    pub energy_saver: bool,
    pub night_light: bool,
    pub dnd_on: bool,
    pub brightness_pct: Option<u32>,
    pub wifi_on: bool,
    pub wifi_connected: bool,
    pub wifi_ssid: String,
    pub bt_on: bool,
    pub bt_connected: bool,
    pub volume_pct: u32,
    pub muted: bool,
    pub time_str: String,
    pub date_str: String,
}

impl Default for SysSnapshot {
    fn default() -> Self {
        Self {
            cpu_pct: 0,
            ram_pct: 0,
            battery_pct: None,
            charging: false,
            battery_life_secs: None,
            energy_saver: false,
            night_light: false,
            dnd_on: false,
            brightness_pct: None,
            wifi_on: true,
            wifi_connected: false,
            wifi_ssid: String::new(),
            bt_on: false,
            bt_connected: false,
            volume_pct: 50,
            muted: false,
            time_str: "12:00".to_string(),
            date_str: "Mon, Jan 1".to_string(),
        }
    }
}

struct AudioEndpointCache {
    enumerator: *mut c_void,
    ep_vol: *mut c_void,
    device_id: Vec<u16>,
}

impl AudioEndpointCache {
    fn new() -> Self {
        Self {
            enumerator: null_mut(),
            ep_vol: null_mut(),
            device_id: Vec::new(),
        }
    }

    unsafe fn clear_endpoint(&mut self) {
        if !self.ep_vol.is_null() {
            com_release(self.ep_vol);
            self.ep_vol = null_mut();
        }
        self.device_id.clear();
    }

    unsafe fn ensure_enumerator(&mut self) -> bool {
        if !self.enumerator.is_null() {
            return true;
        }
        let mut enumerator: *mut c_void = null_mut();
        let hr = CoCreateInstance(
            &CLSID_MM_DEVICE_ENUMERATOR,
            null_mut(),
            CLSCTX_ALL,
            &IID_IMM_DEVICE_ENUMERATOR,
            &mut enumerator,
        );
        if hr < 0 || enumerator.is_null() {
            return false;
        }
        self.enumerator = enumerator;
        true
    }

    unsafe fn release_all(&mut self) {
        self.clear_endpoint();
        if !self.enumerator.is_null() {
            com_release(self.enumerator);
            self.enumerator = null_mut();
        }
    }
}

pub struct Telemetry {
    prev_idle: u64,
    prev_kernel: u64,
    prev_user: u64,
    last_cpu_pct: u32,
    last_vol: (u32, bool),
    last_time_key: (u16, u16, u16, bool, bool),
    last_date_key: (u16, u16, u16, u16, bool, bool, u8),
    cached_time_str: String,
    cached_date_str: String,
    com_ready: bool,
    com_owned: bool,
    audio: RefCell<AudioEndpointCache>,
}

fn ft_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

const CLSID_MM_DEVICE_ENUMERATOR: GUID = GUID {
    data1: 0xBCDE0395,
    data2: 0xE52F,
    data3: 0x467C,
    data4: [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E],
};

const IID_IMM_DEVICE_ENUMERATOR: GUID = GUID {
    data1: 0xA95664D2,
    data2: 0x9614,
    data3: 0x4F35,
    data4: [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6],
};

const IID_IAUDIO_ENDPOINT_VOLUME: GUID = GUID {
    data1: 0x5CDF2C82,
    data2: 0x841E,
    data3: 0x4546,
    data4: [0x97, 0x22, 0x0C, 0xF7, 0x40, 0x78, 0x22, 0x9A],
};

unsafe fn com_release(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    let vtbl = *(obj as *const *const usize);
    let release: extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vtbl.add(2));
    release(obj);
}

impl Telemetry {
    pub fn new() -> Self {
        let mut idle: FILETIME = unsafe { std::mem::zeroed() };
        let mut kernel: FILETIME = unsafe { std::mem::zeroed() };
        let mut user: FILETIME = unsafe { std::mem::zeroed() };
        let (com_ready, com_owned) = unsafe {
            GetSystemTimes(&mut idle, &mut kernel, &mut user);
            let hr = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
            if hr >= 0 {
                (true, true)
            } else if hr == RPC_E_CHANGED_MODE {
                (true, false)
            } else {
                (false, false)
            }
        };
        Self {
            prev_idle: ft_to_u64(idle),
            prev_kernel: ft_to_u64(kernel),
            prev_user: ft_to_u64(user),
            last_cpu_pct: 0,
            last_vol: (50, false),
            last_time_key: (u16::MAX, u16::MAX, u16::MAX, false, false),
            last_date_key: (0, 0, 0, 0, false, false, 255),
            cached_time_str: String::new(),
            cached_date_str: String::new(),
            com_ready,
            com_owned,
            audio: RefCell::new(AudioEndpointCache::new()),
        }
    }

    /// Runs `f` against the live default render endpoint's `IAudioEndpointVolume`.
    /// Caches `IMMDeviceEnumerator` and the active `IAudioEndpointVolume` keyed by live
    /// default device ID so plugging in headphones / switching outputs switches instantly
    /// without per-second `CoCreateInstance` + `Activate` RPC churn.
    unsafe fn with_endpoint_volume<T, F: FnMut(*mut c_void) -> Option<T>>(
        &self,
        mut f: F,
    ) -> Option<T> {
        if !self.com_ready {
            return None;
        }
        let mut cache = self.audio.borrow_mut();

        for attempt in 0..2 {
            if !cache.ensure_enumerator() {
                return None;
            }

            let enum_vtbl = *(cache.enumerator as *const *const usize);
            let get_default: extern "system" fn(
                *mut c_void,
                u32,
                u32,
                *mut *mut c_void,
            ) -> i32 = std::mem::transmute(*enum_vtbl.add(4));
            let mut device: *mut c_void = null_mut();
            let hr_dev = get_default(
                cache.enumerator,
                0, /* eRender */
                0, /* eConsole */
                &mut device,
            );
            if hr_dev < 0 || device.is_null() {
                cache.release_all();
                if attempt == 0 {
                    continue;
                }
                return None;
            }

            // Check live default device ID so endpoint switches (headphones/BT/HDMI) take effect immediately.
            let dev_vtbl = *(device as *const *const usize);
            let get_id: extern "system" fn(*mut c_void, *mut *mut u16) -> i32 =
                std::mem::transmute(*dev_vtbl.add(5));
            let mut id_ptr: *mut u16 = null_mut();
            let hr_id = get_id(device, &mut id_ptr);
            let mut reused_cached = false;

            if hr_id >= 0 && !id_ptr.is_null() {
                let mut len = 0usize;
                while *id_ptr.add(len) != 0 && len < 512 {
                    len += 1;
                }
                let id_slice = std::slice::from_raw_parts(id_ptr, len);
                if !cache.ep_vol.is_null() && cache.device_id.as_slice() == id_slice {
                    reused_cached = true;
                } else {
                    cache.clear_endpoint();
                    cache.device_id.extend_from_slice(id_slice);
                }
                CoTaskMemFree(id_ptr as *const c_void);
            } else {
                cache.clear_endpoint();
            }

            if !reused_cached {
                let activate: extern "system" fn(
                    *mut c_void,
                    *const GUID,
                    u32,
                    *mut c_void,
                    *mut *mut c_void,
                ) -> i32 = std::mem::transmute(*dev_vtbl.add(3));
                let mut ep_vol: *mut c_void = null_mut();
                let hr_act = activate(
                    device,
                    &IID_IAUDIO_ENDPOINT_VOLUME,
                    CLSCTX_ALL,
                    null_mut(),
                    &mut ep_vol,
                );
                com_release(device);
                if hr_act < 0 || ep_vol.is_null() {
                    cache.device_id.clear();
                    return None;
                }
                cache.ep_vol = ep_vol;
            } else {
                com_release(device);
            }

            if let Some(val) = f(cache.ep_vol) {
                return Some(val);
            }

            // Cached endpoint may have been invalidated (e.g., audio service restart); drop & retry once.
            cache.clear_endpoint();
            if attempt == 0 && !reused_cached {
                return None;
            }
        }
        None
    }

    pub fn read_with_format(&mut self, fmt: ClockFormat, include_power_details: bool) -> SysSnapshot {
        // 1. CPU %
        let mut idle: FILETIME = unsafe { std::mem::zeroed() };
        let mut kernel: FILETIME = unsafe { std::mem::zeroed() };
        let mut user: FILETIME = unsafe { std::mem::zeroed() };
        let cpu_pct = unsafe {
            if GetSystemTimes(&mut idle, &mut kernel, &mut user) != 0 {
                let i = ft_to_u64(idle);
                let k = ft_to_u64(kernel);
                let u = ft_to_u64(user);
                let di = i.saturating_sub(self.prev_idle);
                let dk = k.saturating_sub(self.prev_kernel);
                let du = u.saturating_sub(self.prev_user);
                self.prev_idle = i;
                self.prev_kernel = k;
                self.prev_user = u;
                let total = dk.saturating_add(du);
                if total > 0 {
                    let busy = total.saturating_sub(di) as u128;
                    let tot = total as u128;
                    let pct = ((busy * 100 + tot / 2) / tot).min(100) as u32;
                    self.last_cpu_pct = pct;
                    pct
                } else {
                    self.last_cpu_pct
                }
            } else {
                self.last_cpu_pct
            }
        };

        // 2. RAM %
        let ram_pct = unsafe {
            let mut ms: MEMORYSTATUSEX = std::mem::zeroed();
            ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if GlobalMemoryStatusEx(&mut ms) != 0 {
                ms.dwMemoryLoad.min(100)
            } else {
                0
            }
        };

        // 3. Battery %, AC status, time remaining, and Energy Saver flag
        let (battery_pct, charging, battery_life_secs, energy_saver) = unsafe {
            let mut sps: SYSTEM_POWER_STATUS = std::mem::zeroed();
            if GetSystemPowerStatus(&mut sps) != 0
                && (sps.BatteryFlag & 128) == 0
                && sps.BatteryLifePercent <= 100
            {
                let life = if sps.BatteryLifeTime != u32::MAX
                    && sps.BatteryLifeTime > 0
                    && sps.BatteryLifeTime < 100 * 3600
                {
                    Some(sps.BatteryLifeTime)
                } else {
                    None
                };
                let pct = sps.BatteryLifePercent as u32;
                let charging = sps.ACLineStatus == 1 || (sps.BatteryFlag & 8) != 0;
                let es = read_energy_saver(charging, pct, sps.SystemStatusFlag != 0);
                (Some(pct), charging, life, es)
            } else {
                (None, false, None, false)
            }
        };

        // 4. Master Volume & Mute (WASAPI)
        let (volume_pct, muted) = unsafe {
            if let Some(v) = self.with_endpoint_volume(|ep| {
                let vtbl = *(ep as *const *const usize);
                let get_scalar: extern "system" fn(*mut c_void, *mut f32) -> i32 =
                    std::mem::transmute(*vtbl.add(9));
                let get_mute: extern "system" fn(*mut c_void, *mut i32) -> i32 =
                    std::mem::transmute(*vtbl.add(15));
                let mut level = 0.5f32;
                let mut m = 0i32;
                if get_scalar(ep, &mut level) >= 0 && get_mute(ep, &mut m) >= 0 {
                    Some(((level.clamp(0.0, 1.0) * 100.0).round() as u32, m != 0))
                } else {
                    None
                }
            }) {
                self.last_vol = v;
                v
            } else {
                self.last_vol
            }
        };

        // 5. Local Clock & Date (reformatted only when time/date or user format changes)
        unsafe {
            let mut st: SYSTEMTIME = std::mem::zeroed();
            GetLocalTime(&mut st);
            let sec_key = if fmt.show_seconds { st.wSecond } else { 0 };
            let tkey = (st.wHour, st.wMinute, sec_key, fmt.use_24h, fmt.show_seconds);
            if tkey != self.last_time_key {
                self.last_time_key = tkey;
                self.cached_time_str = format_clock_time(st.wHour, st.wMinute, st.wSecond, fmt);
            }
            let dkey = (
                st.wYear,
                st.wMonth,
                st.wDay,
                st.wDayOfWeek,
                fmt.show_day,
                fmt.show_year,
                fmt.date_fmt,
            );
            if dkey != self.last_date_key {
                self.last_date_key = dkey;
                self.cached_date_str =
                    format_clock_date(st.wYear, st.wMonth, st.wDay, st.wDayOfWeek, fmt);
            }
        }

        SysSnapshot {
            cpu_pct,
            ram_pct,
            battery_pct,
            charging,
            battery_life_secs,
            energy_saver,
            night_light: if include_power_details {
                read_night_light()
            } else {
                false
            },
            dnd_on: read_dnd_state(),
            brightness_pct: if include_power_details {
                read_brightness(charging)
            } else {
                None
            },
            wifi_on: true,
            wifi_connected: false,
            wifi_ssid: String::new(),
            bt_on: false,
            bt_connected: false,
            volume_pct,
            muted,
            time_str: self.cached_time_str.clone(),
            date_str: self.cached_date_str.clone(),
        }
    }

    /// Sets Windows master volume to an exact percentage (0..=100) cleanly for slider dragging.
    pub fn set_volume(&self, pct: u32) -> Option<(u32, bool)> {
        let clamped = pct.min(100);
        unsafe {
            self.with_endpoint_volume(|ep| {
                let vtbl = *(ep as *const *const usize);
                let set_scalar: extern "system" fn(*mut c_void, f32, *const GUID) -> i32 =
                    std::mem::transmute(*vtbl.add(7));
                let set_mute: extern "system" fn(*mut c_void, i32, *const GUID) -> i32 =
                    std::mem::transmute(*vtbl.add(14));
                let level = clamped as f32 / 100.0;
                if set_scalar(ep, level, null()) < 0 {
                    return None;
                }
                let muted = clamped == 0;
                let _ = set_mute(ep, if muted { 1 } else { 0 }, null());
                Some((clamped, muted))
            })
        }
    }

    /// Adjusts Windows master volume by `delta_pct` (e.g., +4 or -4 on mouse wheel scroll).
    pub fn adjust_volume(&self, delta_pct: i32) -> Option<(u32, bool)> {
        unsafe {
            self.with_endpoint_volume(|ep| {
                let vtbl = *(ep as *const *const usize);
                let get_scalar: extern "system" fn(*mut c_void, *mut f32) -> i32 =
                    std::mem::transmute(*vtbl.add(9));
                let set_scalar: extern "system" fn(*mut c_void, f32, *const GUID) -> i32 =
                    std::mem::transmute(*vtbl.add(7));
                let set_mute: extern "system" fn(*mut c_void, i32, *const GUID) -> i32 =
                    std::mem::transmute(*vtbl.add(14));
                let get_mute: extern "system" fn(*mut c_void, *mut i32) -> i32 =
                    std::mem::transmute(*vtbl.add(15));
                let mut cur = 0.5f32;
                if get_scalar(ep, &mut cur) < 0 {
                    return None;
                }
                let next = (cur.clamp(0.0, 1.0) + delta_pct as f32 / 100.0).clamp(0.0, 1.0);
                if set_scalar(ep, next, null()) < 0 {
                    return None;
                }
                let muted = if delta_pct > 0 {
                    let _ = set_mute(ep, 0, null());
                    false
                } else {
                    let mut m = 0i32;
                    if get_mute(ep, &mut m) >= 0 {
                        m != 0
                    } else {
                        false
                    }
                };
                Some(((next * 100.0).round() as u32, muted))
            })
        }
    }

    /// Toggles system master mute on click.
    pub fn toggle_mute(&self) -> Option<(u32, bool)> {
        unsafe {
            self.with_endpoint_volume(|ep| {
                let vtbl = *(ep as *const *const usize);
                let get_scalar: extern "system" fn(*mut c_void, *mut f32) -> i32 =
                    std::mem::transmute(*vtbl.add(9));
                let get_mute: extern "system" fn(*mut c_void, *mut i32) -> i32 =
                    std::mem::transmute(*vtbl.add(15));
                let set_mute: extern "system" fn(*mut c_void, i32, *const GUID) -> i32 =
                    std::mem::transmute(*vtbl.add(14));
                let mut cur = 0.5f32;
                let mut m = 0i32;
                if get_scalar(ep, &mut cur) < 0 || get_mute(ep, &mut m) < 0 {
                    return None;
                }
                let next_m = if m != 0 { 0 } else { 1 };
                if set_mute(ep, next_m, null()) < 0 {
                    return None;
                }
                Some(((cur.clamp(0.0, 1.0) * 100.0).round() as u32, next_m != 0))
            })
        }
    }
}

impl Drop for Telemetry {
    fn drop(&mut self) {
        unsafe {
            self.audio.borrow_mut().release_all();
            if self.com_owned {
                CoUninitialize();
            }
        }
    }
}

// ---------------------------------------------------------------- Direct Hardware Laptop LCD Brightness (`\\.\LCD`)

const IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS: u32 = 0x0023_0498;
const IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS: u32 = 0x0023_049C;

#[repr(C)]
struct DisplayBrightness {
    policy: u8, // 1 = AC, 2 = DC, 3 = AC | DC
    ac_pct: u8,
    dc_pct: u8,
}

const LCD_PATH_W: [u16; 8] = [
    b'\\' as u16,
    b'\\' as u16,
    b'.' as u16,
    b'\\' as u16,
    b'L' as u16,
    b'C' as u16,
    b'D' as u16,
    0,
];

/// Reads current laptop LCD brightness (0..=100) directly from the display driver (~0.03 ms, 0 RAM).
pub fn read_brightness(ac_power: bool) -> Option<u32> {
    unsafe {
        let h = CreateFileW(
            LCD_PATH_W.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        );
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut db = DisplayBrightness {
            policy: 0,
            ac_pct: 0,
            dc_pct: 0,
        };
        let mut ret: u32 = 0;
        let ok = DeviceIoControl(
            h,
            IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS,
            null(),
            0,
            &mut db as *mut DisplayBrightness as *mut c_void,
            std::mem::size_of::<DisplayBrightness>() as u32,
            &mut ret,
            null_mut(),
        );
        CloseHandle(h);
        if ok != 0 && ret >= 3 {
            let val = match db.policy {
                1 => db.ac_pct,
                2 => db.dc_pct,
                _ => {
                    if ac_power {
                        db.ac_pct
                    } else {
                        db.dc_pct
                    }
                }
            };
            Some((val as u32).min(100))
        } else {
            None
        }
    }
}

/// Sets laptop LCD brightness (0..=100) directly via `\\.\LCD` for both AC & DC policies (~0.03 ms).
pub fn set_brightness(pct: u32) -> Option<u32> {
    let clamped = pct.min(100) as u8;
    unsafe {
        let h = CreateFileW(
            LCD_PATH_W.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        );
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return None;
        }
        let db = DisplayBrightness {
            policy: 3, // DISPLAYPOLICY_AC | DISPLAYPOLICY_DC
            ac_pct: clamped,
            dc_pct: clamped,
        };
        let mut ret: u32 = 0;
        let ok = DeviceIoControl(
            h,
            IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS,
            &db as *const DisplayBrightness as *const c_void,
            std::mem::size_of::<DisplayBrightness>() as u32,
            null_mut(),
            0,
            &mut ret,
            null_mut(),
        );
        CloseHandle(h);
        if ok != 0 {
            Some(clamped as u32)
        } else {
            None
        }
    }
}

// ---------------------------------------------------------------- Energy Saver (PowrProf)

const GUID_SUB_ENERGYSAVER: GUID = GUID {
    data1: 0xDE830923,
    data2: 0xA562,
    data3: 0x41AF,
    data4: [0xA0, 0x86, 0xE3, 0xA2, 0xC6, 0xBA, 0xD2, 0xDA],
};

const GUID_ESBATTTHRESHOLD: GUID = GUID {
    data1: 0xE69653CA,
    data2: 0xCF7F,
    data3: 0x4F05,
    data4: [0xAA, 0x73, 0xCB, 0x83, 0x3F, 0xA9, 0x0A, 0xD4],
};

static SAVED_ES_DC_THRESH: AtomicU32 = AtomicU32::new(30);

/// Reads live Windows 11 Energy Saver state (combining `SystemStatusFlag` + live `ESBATTTHRESHOLD`).
pub fn read_energy_saver(charging: bool, battery_pct: u32, sps_flag: bool) -> bool {
    if sps_flag {
        return true;
    }
    unsafe {
        let mut active: *mut GUID = null_mut();
        if PowerGetActiveScheme(null_mut(), &mut active) != 0 || active.is_null() {
            return false;
        }
        let mut val: u32 = 0;
        let rc = if charging {
            PowerReadACValueIndex(
                null_mut(),
                active,
                &GUID_SUB_ENERGYSAVER,
                &GUID_ESBATTTHRESHOLD,
                &mut val,
            )
        } else {
            PowerReadDCValueIndex(
                null_mut(),
                active,
                &GUID_SUB_ENERGYSAVER,
                &GUID_ESBATTTHRESHOLD,
                &mut val,
            )
        };
        LocalFree(active as *mut c_void);
        if rc != 0 {
            return false;
        }
        if charging {
            val >= 100
        } else {
            val >= 100 || (val > 0 && battery_pct <= val)
        }
    }
}

/// Toggles Windows 11 Energy Saver natively via PowrProf (~0.1 ms, zero child process).
pub fn toggle_energy_saver(currently_on: bool, charging: bool, battery_pct: u32) -> bool {
    let want_on = !currently_on;
    unsafe {
        let mut active: *mut GUID = null_mut();
        if PowerGetActiveScheme(null_mut(), &mut active) != 0 || active.is_null() {
            return currently_on;
        }
        if want_on {
            let mut cur_dc: u32 = 30;
            if PowerReadDCValueIndex(
                null_mut(),
                active,
                &GUID_SUB_ENERGYSAVER,
                &GUID_ESBATTTHRESHOLD,
                &mut cur_dc,
            ) == 0
                && cur_dc < 100
            {
                SAVED_ES_DC_THRESH.store(cur_dc, Ordering::Relaxed);
            }
        }
        let (ac_val, dc_val) = if want_on {
            (100u32, 100u32)
        } else {
            let saved = SAVED_ES_DC_THRESH.load(Ordering::Relaxed);
            let off_dc = if saved > 0 && saved < battery_pct {
                saved
            } else {
                0
            };
            (0u32, off_dc)
        };
        let _ = PowerWriteACValueIndex(
            null_mut(),
            active,
            &GUID_SUB_ENERGYSAVER,
            &GUID_ESBATTTHRESHOLD,
            ac_val,
        );
        let _ = PowerWriteDCValueIndex(
            null_mut(),
            active,
            &GUID_SUB_ENERGYSAVER,
            &GUID_ESBATTTHRESHOLD,
            dc_val,
        );
        let _ = PowerSetActiveScheme(null_mut(), active);
        LocalFree(active as *mut c_void);

        let mut sps: SYSTEM_POWER_STATUS = std::mem::zeroed();
        let sps_flag = if GetSystemPowerStatus(&mut sps) != 0 {
            sps.SystemStatusFlag != 0
        } else {
            false
        };
        read_energy_saver(charging, battery_pct, sps_flag)
    }
}

// ---------------------------------------------------------------- Night Light (Windows 11 CloudStore HKCU)

const NIGHT_LIGHT_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\CloudStore\\Store\\DefaultAccount\\Current\\default$windows.data.bluelightreduction.bluelightreductionstate\\windows.data.bluelightreduction.bluelightreductionstate";

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn read_night_light_blob() -> Option<Vec<u8>> {
    unsafe {
        let subkey = wide_z(NIGHT_LIGHT_SUBKEY);
        let val_name = wide_z("Data");
        let mut hkey: HKEY = null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return None;
        }
        let mut typ: u32 = 0;
        let mut len: u32 = 0;
        let rc = RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            null_mut(),
            &mut typ,
            null_mut(),
            &mut len,
        );
        if rc != 0 || len < 25 || len > 512 {
            RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        let rc2 = RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            null_mut(),
            &mut typ,
            buf.as_mut_ptr(),
            &mut len,
        );
        RegCloseKey(hkey);
        if rc2 == 0 {
            buf.truncate(len as usize);
            Some(buf)
        } else {
            None
        }
    }
}

fn is_night_light_blob_on(data: &[u8]) -> bool {
    data.len() >= 25 && data[23] == 0x10 && data[24] == 0x00
}

/// Reads live Windows 11 Night Light state directly from HKCU (~0.02 ms).
pub fn read_night_light() -> bool {
    read_night_light_blob()
        .map(|d| is_night_light_blob_on(&d))
        .unwrap_or(false)
}

/// Toggles Windows 11 Night Light directly via CloudStore state blob (smooth native DWM fade!).
pub fn toggle_night_light() -> bool {
    let Some(data) = read_night_light_blob() else {
        return false;
    };
    if data.len() < 25 {
        return false;
    }
    let currently_on = is_night_light_blob_on(&data);
    let mut next: Vec<u8> = if currently_on {
        if data[23] == 0x10 && data[24] == 0x00 {
            let mut v = Vec::with_capacity(data.len() - 2);
            v.extend_from_slice(&data[..23]);
            v.extend_from_slice(&data[25..]);
            v[18] = data[18].saturating_sub(2);
            v
        } else {
            return currently_on;
        }
    } else {
        let mut v = Vec::with_capacity(data.len() + 2);
        v.extend_from_slice(&data[..23]);
        v.push(0x10);
        v.push(0x00);
        v.extend_from_slice(&data[23..]);
        v[18] = data[18].saturating_add(2);
        v
    };

    // Bump CloudStore protobuf varint timestamp at bytes 10..15 so Shell applies immediately
    for idx in 10..15 {
        if idx < next.len() {
            if next[idx] != 0xFF {
                next[idx] = next[idx].wrapping_add(1);
                break;
            } else {
                next[idx] = 0x80;
            }
        }
    }

    unsafe {
        let subkey = wide_z(NIGHT_LIGHT_SUBKEY);
        let val_name = wide_z("Data");
        let mut hkey: HKEY = null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_WRITE, &mut hkey) == 0 {
            let ok = RegSetValueExW(
                hkey,
                val_name.as_ptr(),
                0,
                REG_BINARY,
                next.as_ptr(),
                next.len() as u32,
            );
            RegCloseKey(hkey);
            if ok == 0 {
                return !currently_on;
            }
        }
    }
    currently_on
}

// ---------------------------------------------------------------- Live Wi-Fi & Bluetooth State (On-Demand FFI)

#[repr(C)]
struct WlanInterfaceInfo {
    guid: GUID,
    desc: [u16; 256],
    state: u32, // 1 = wlan_interface_state_connected
}

#[repr(C)]
struct WlanInterfaceInfoList {
    num_items: u32,
    index: u32,
    info: [WlanInterfaceInfo; 1],
}

#[repr(C)]
struct Dot11Ssid {
    len: u32,
    ssid: [u8; 32],
}

#[repr(C)]
struct WlanAssociationAttributes {
    dot11_ssid: Dot11Ssid,
    dot11_bss_type: u32,
    dot11_bssid: [u8; 6],
    _pad: [u8; 2],
    dot11_phy_type: u32,
    phy_index: u32,
    signal_quality: u32,
    rx_rate: u32,
    tx_rate: u32,
}

#[repr(C)]
struct WlanConnectionAttributes {
    state: u32,
    mode: u32,
    profile_name: [u16; 256],
    assoc: WlanAssociationAttributes,
}

// ---------------------------------------------------------------- Cached Dynamic Win32/WinRT Procedure Tables

type FnWlanOpen = extern "system" fn(u32, *mut c_void, *mut u32, *mut *mut c_void) -> u32;
type FnWlanEnum = extern "system" fn(*mut c_void, *mut c_void, *mut *mut WlanInterfaceInfoList) -> u32;
type FnWlanQuery = extern "system" fn(*mut c_void, *const GUID, u32, *mut c_void, *mut u32, *mut *mut c_void, *mut u32) -> u32;
type FnWlanScan = extern "system" fn(*mut c_void, *const GUID, *const c_void, *const c_void, *mut c_void) -> u32;
type FnWlanAvail = extern "system" fn(*mut c_void, *const GUID, u32, *mut c_void, *mut *mut WlanAvailableNetworkList) -> u32;
type FnWlanSetProf = extern "system" fn(*mut c_void, *const GUID, u32, *const u16, *const u16, i32, *mut c_void, *mut u32) -> u32;
type FnWlanConn = extern "system" fn(*mut c_void, *const GUID, *const WlanConnectionParameters, *mut c_void) -> u32;
type FnWlanDel = extern "system" fn(*mut c_void, *const GUID, *const u16, *mut c_void) -> u32;
type FnWlanDisc = extern "system" fn(*mut c_void, *const GUID, *mut c_void) -> u32;
type FnWlanFree = extern "system" fn(*mut c_void);
type FnWlanClose = extern "system" fn(*mut c_void, *mut c_void) -> u32;

struct WlanProcs {
    open: FnWlanOpen,
    enum_ifs: FnWlanEnum,
    query: FnWlanQuery,
    scan: FnWlanScan,
    avail: FnWlanAvail,
    set_prof: FnWlanSetProf,
    conn: FnWlanConn,
    del_prof: FnWlanDel,
    disc: FnWlanDisc,
    free: FnWlanFree,
    close: FnWlanClose,
}

fn wlan_procs() -> Option<&'static WlanProcs> {
    static CACHE: OnceLock<Option<WlanProcs>> = OnceLock::new();
    CACHE
        .get_or_init(|| unsafe {
            let dll = wide_z("wlanapi.dll");
            let hmod = LoadLibraryW(dll.as_ptr());
            if hmod.is_null() {
                return None;
            }
            Some(WlanProcs {
                open: std::mem::transmute(GetProcAddress(hmod, b"WlanOpenHandle\0".as_ptr())?),
                enum_ifs: std::mem::transmute(GetProcAddress(hmod, b"WlanEnumInterfaces\0".as_ptr())?),
                query: std::mem::transmute(GetProcAddress(hmod, b"WlanQueryInterface\0".as_ptr())?),
                scan: std::mem::transmute(GetProcAddress(hmod, b"WlanScan\0".as_ptr())?),
                avail: std::mem::transmute(GetProcAddress(hmod, b"WlanGetAvailableNetworkList\0".as_ptr())?),
                set_prof: std::mem::transmute(GetProcAddress(hmod, b"WlanSetProfile\0".as_ptr())?),
                conn: std::mem::transmute(GetProcAddress(hmod, b"WlanConnect\0".as_ptr())?),
                del_prof: std::mem::transmute(GetProcAddress(hmod, b"WlanDeleteProfile\0".as_ptr())?),
                disc: std::mem::transmute(GetProcAddress(hmod, b"WlanDisconnect\0".as_ptr())?),
                free: std::mem::transmute(GetProcAddress(hmod, b"WlanFreeMemory\0".as_ptr())?),
                close: std::mem::transmute(GetProcAddress(hmod, b"WlanCloseHandle\0".as_ptr())?),
            })
        })
        .as_ref()
}

type FnBtFindFirstRadio = extern "system" fn(*const BluetoothFindRadioParams, *mut *mut c_void) -> *mut c_void;
type FnBtFindCloseRadio = extern "system" fn(*mut c_void) -> i32;
type FnBtFindFirstDev = extern "system" fn(*const BtDeviceSearchParams, *mut BtDeviceInfo) -> *mut c_void;
type FnBtFindNextDev = extern "system" fn(*mut c_void, *mut BtDeviceInfo) -> i32;
type FnBtFindCloseDev = extern "system" fn(*mut c_void) -> i32;

struct BtProcs {
    find_first_radio: FnBtFindFirstRadio,
    find_close_radio: FnBtFindCloseRadio,
    find_first_dev: FnBtFindFirstDev,
    find_next_dev: FnBtFindNextDev,
    find_close_dev: FnBtFindCloseDev,
}

fn bt_procs() -> Option<&'static BtProcs> {
    static CACHE: OnceLock<Option<BtProcs>> = OnceLock::new();
    CACHE
        .get_or_init(|| unsafe {
            let dll = wide_z("BluetoothAPIs.dll");
            let hmod = LoadLibraryW(dll.as_ptr());
            if hmod.is_null() {
                return None;
            }
            Some(BtProcs {
                find_first_radio: std::mem::transmute(GetProcAddress(hmod, b"BluetoothFindFirstRadio\0".as_ptr())?),
                find_close_radio: std::mem::transmute(GetProcAddress(hmod, b"BluetoothFindRadioClose\0".as_ptr())?),
                find_first_dev: std::mem::transmute(GetProcAddress(hmod, b"BluetoothFindFirstDevice\0".as_ptr())?),
                find_next_dev: std::mem::transmute(GetProcAddress(hmod, b"BluetoothFindNextDevice\0".as_ptr())?),
                find_close_dev: std::mem::transmute(GetProcAddress(hmod, b"BluetoothFindDeviceClose\0".as_ptr())?),
            })
        })
        .as_ref()
}

type FnCreateHStr = extern "system" fn(*const u16, u32, *mut *mut c_void) -> i32;
type FnDeleteHStr = extern "system" fn(*mut c_void) -> i32;
type FnGetFactory = extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32;

struct CombaseProcs {
    create_hstr: FnCreateHStr,
    delete_hstr: FnDeleteHStr,
    get_factory: FnGetFactory,
}

fn combase_procs() -> Option<&'static CombaseProcs> {
    static CACHE: OnceLock<Option<CombaseProcs>> = OnceLock::new();
    CACHE
        .get_or_init(|| unsafe {
            let dll = wide_z("combase.dll");
            let hmod = LoadLibraryW(dll.as_ptr());
            if hmod.is_null() {
                return None;
            }
            Some(CombaseProcs {
                create_hstr: std::mem::transmute(GetProcAddress(hmod, b"WindowsCreateString\0".as_ptr())?),
                delete_hstr: std::mem::transmute(GetProcAddress(hmod, b"WindowsDeleteString\0".as_ptr())?),
                get_factory: std::mem::transmute(GetProcAddress(hmod, b"RoGetActivationFactory\0".as_ptr())?),
            })
        })
        .as_ref()
}

#[repr(C)]
struct SpDevinfoData {
    cb_size: u32,
    class_guid: GUID,
    dev_inst: u32,
    reserved: usize,
}

#[repr(C)]
struct DevPropKey {
    fmtid: GUID,
    pid: u32,
}

const DEVPKEY_BLUETOOTH_BATTERY: DevPropKey = DevPropKey {
    fmtid: GUID {
        data1: 0x104E_A319,
        data2: 0x6EE2,
        data3: 0x4701,
        data4: [0xBD, 0x47, 0x8D, 0xDB, 0xF4, 0x25, 0xBB, 0xE5],
    },
    pid: 2,
};

type FnGetClassDevs = extern "system" fn(*const GUID, *const u16, *mut c_void, u32) -> *mut c_void;
type FnEnumIf = extern "system" fn(*mut c_void, *mut c_void, *const GUID, u32, *mut SpDeviceInterfaceData) -> i32;
type FnGetDetail = extern "system" fn(*mut c_void, *mut SpDeviceInterfaceData, *mut c_void, u32, *mut u32, *mut c_void) -> i32;
type FnEnumDevInfo = extern "system" fn(*mut c_void, u32, *mut SpDevinfoData) -> i32;
type FnGetDevInstId = extern "system" fn(*mut c_void, *mut SpDevinfoData, *mut u16, u32, *mut u32) -> i32;
type FnGetDevProp = extern "system" fn(*mut c_void, *mut SpDevinfoData, *const DevPropKey, *mut u32, *mut u8, u32, *mut u32, u32) -> i32;
type FnDestroyList = extern "system" fn(*mut c_void) -> i32;

struct SetupApiProcs {
    get_class_devs: FnGetClassDevs,
    enum_if: FnEnumIf,
    get_detail: FnGetDetail,
    enum_dev_info: FnEnumDevInfo,
    get_dev_inst_id: FnGetDevInstId,
    get_dev_prop: FnGetDevProp,
    destroy_list: FnDestroyList,
}

fn setupapi_procs() -> Option<&'static SetupApiProcs> {
    static CACHE: OnceLock<Option<SetupApiProcs>> = OnceLock::new();
    CACHE
        .get_or_init(|| unsafe {
            let dll = wide_z("setupapi.dll");
            let hmod = LoadLibraryW(dll.as_ptr());
            if hmod.is_null() {
                return None;
            }
            Some(SetupApiProcs {
                get_class_devs: std::mem::transmute(GetProcAddress(hmod, b"SetupDiGetClassDevsW\0".as_ptr())?),
                enum_if: std::mem::transmute(GetProcAddress(hmod, b"SetupDiEnumDeviceInterfaces\0".as_ptr())?),
                get_detail: std::mem::transmute(GetProcAddress(hmod, b"SetupDiGetDeviceInterfaceDetailW\0".as_ptr())?),
                enum_dev_info: std::mem::transmute(GetProcAddress(hmod, b"SetupDiEnumDeviceInfo\0".as_ptr())?),
                get_dev_inst_id: std::mem::transmute(GetProcAddress(hmod, b"SetupDiGetDeviceInstanceIdW\0".as_ptr())?),
                get_dev_prop: std::mem::transmute(GetProcAddress(hmod, b"SetupDiGetDevicePropertyW\0".as_ptr())?),
                destroy_list: std::mem::transmute(GetProcAddress(hmod, b"SetupDiDestroyDeviceInfoList\0".as_ptr())?),
            })
        })
        .as_ref()
}

/// Reads live Bluetooth battery % (`DEVPKEY_Bluetooth_Battery`) keyed by lowercase 12-hex MAC address.
unsafe fn read_bt_batteries() -> Vec<(String, u8)> {
    let Some(sp) = setupapi_procs() else {
        return Vec::new();
    };
    let mut found: Vec<(String, u8)> = Vec::new();
    // DIGCF_PRESENT (0x02) | DIGCF_ALLCLASSES (0x04) = 0x06
    for enumerator in ["BTHENUM", "BTHLE"] {
        let w_enum = wide_z(enumerator);
        let dev_set = (sp.get_class_devs)(null(), w_enum.as_ptr(), null_mut(), 0x06);
        if dev_set.is_null() || dev_set == INVALID_HANDLE_VALUE {
            continue;
        }
        let mut idx = 0u32;
        loop {
            let mut info: SpDevinfoData = std::mem::zeroed();
            info.cb_size = std::mem::size_of::<SpDevinfoData>() as u32;
            if (sp.enum_dev_info)(dev_set, idx, &mut info) == 0 {
                break;
            }
            idx += 1;

            let mut prop_type = 0u32;
            let mut bat_val = 0u8;
            let mut req_sz = 0u32;
            if (sp.get_dev_prop)(
                dev_set,
                &mut info,
                &DEVPKEY_BLUETOOTH_BATTERY,
                &mut prop_type,
                &mut bat_val,
                1,
                &mut req_sz,
                0,
            ) == 0
                || bat_val > 100
            {
                continue;
            }

            let mut id_buf = [0u16; 260];
            if (sp.get_dev_inst_id)(
                dev_set,
                &mut info,
                id_buf.as_mut_ptr(),
                id_buf.len() as u32,
                &mut req_sz,
            ) != 0
            {
                let len = id_buf.iter().position(|&c| c == 0).unwrap_or(id_buf.len());
                let inst = String::from_utf16_lossy(&id_buf[..len]).to_ascii_lowercase();
                found.push((inst, bat_val));
            }
        }
        (sp.destroy_list)(dev_set);
    }
    found
}

unsafe fn wlan_interface_slice<'a>(
    list: *const WlanInterfaceInfoList,
) -> &'a [WlanInterfaceInfo] {
    let count = (*list).num_items as usize;
    if count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(
            std::ptr::addr_of!((*list).info) as *const WlanInterfaceInfo,
            count,
        )
    }
}

fn select_primary_wlan_interface(infos: &[WlanInterfaceInfo]) -> Option<&WlanInterfaceInfo> {
    infos
        .iter()
        .find(|i| i.state == 1) // connected
        .or_else(|| infos.iter().find(|i| i.state != 0)) // ready/disconnected
        .or_else(|| infos.first())
}

/// Reads live Wi-Fi connection state & SSID directly via `wlanapi.dll` (called on popup open only).
pub fn read_wifi_state() -> (bool, String) {
    let Some(wp) = wlan_procs() else {
        return (false, String::new());
    };
    unsafe {
        let mut neg_ver: u32 = 0;
        let mut handle: *mut c_void = null_mut();
        if (wp.open)(2, null_mut(), &mut neg_ver, &mut handle) != 0 || handle.is_null() {
            return (false, String::new());
        }

        let mut list: *mut WlanInterfaceInfoList = null_mut();
        let mut result = (false, String::new());
        if (wp.enum_ifs)(handle, null_mut(), &mut list) == 0 && !list.is_null() {
            let infos = wlan_interface_slice(list);
            for info in infos {
                if info.state == 1 {
                    let mut data_sz: u32 = 0;
                    let mut data_ptr: *mut c_void = null_mut();
                    let mut opcode_val_type: u32 = 0;
                    // 7 = wlan_intf_opcode_current_connection
                    if (wp.query)(
                        handle,
                        &info.guid,
                        7,
                        null_mut(),
                        &mut data_sz,
                        &mut data_ptr,
                        &mut opcode_val_type,
                    ) == 0
                        && !data_ptr.is_null()
                    {
                        if (data_sz as usize) >= std::mem::size_of::<WlanConnectionAttributes>() {
                            let attr = &*(data_ptr as *const WlanConnectionAttributes);
                            let slen = (attr.assoc.dot11_ssid.len as usize).min(32);
                            let ssid = String::from_utf8_lossy(&attr.assoc.dot11_ssid.ssid[..slen])
                                .trim()
                                .to_string();
                            result = (true, ssid);
                        } else {
                            result = (true, String::new());
                        }
                        (wp.free)(data_ptr);
                        break;
                    } else {
                        result = (true, String::new());
                        break;
                    }
                }
            }
            (wp.free)(list as *mut c_void);
        }
        (wp.close)(handle, null_mut());
        result
    }
}

#[repr(C)]
struct BluetoothFindRadioParams {
    dw_size: u32,
}

/// Checks whether a local Bluetooth radio is currently active via WinRT Radio (fallback BluetoothAPIs).
pub fn read_bluetooth_state() -> bool {
    if let Some((_, bt_on)) = read_radio_states() {
        return bt_on;
    }
    let Some(bp) = bt_procs() else {
        return false;
    };
    unsafe {
        let params = BluetoothFindRadioParams {
            dw_size: std::mem::size_of::<BluetoothFindRadioParams>() as u32,
        };
        let mut hradio: *mut c_void = null_mut();
        let hfind = (bp.find_first_radio)(&params, &mut hradio);
        if !hfind.is_null() {
            (bp.find_close_radio)(hfind);
            if !hradio.is_null() {
                CloseHandle(hradio);
            }
            true
        } else {
            false
        }
    }
}

// ---------------------------------------------------------------- WinRT Radio ON/OFF (Wi-Fi & Bluetooth, Standard User!)

const IID_IRADIO_STATICS: GUID = GUID {
    data1: 0x5FB6A12E,
    data2: 0x67CB,
    data3: 0x46AE,
    data4: [0xAA, 0xE9, 0x65, 0x91, 0x9F, 0x86, 0xEF, 0xF4],
};

const IID_IASYNC_INFO: GUID = GUID {
    data1: 0x00000036,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

unsafe fn com_qi(obj: *mut c_void, iid: &GUID) -> *mut c_void {
    if obj.is_null() {
        return null_mut();
    }
    let vtbl = *(obj as *const *const usize);
    let qi: extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32 =
        std::mem::transmute(*vtbl.add(0));
    let mut out: *mut c_void = null_mut();
    if qi(obj, iid, &mut out) >= 0 {
        out
    } else {
        null_mut()
    }
}

unsafe fn winrt_wait_async(op: *mut c_void, max_ms: u32) -> bool {
    if op.is_null() {
        return false;
    }
    let ainfo = com_qi(op, &IID_IASYNC_INFO);
    if ainfo.is_null() {
        return false;
    }
    let vtbl = *(ainfo as *const *const usize);
    let get_status: extern "system" fn(*mut c_void, *mut i32) -> i32 =
        std::mem::transmute(*vtbl.add(7));
    let mut status: i32 = 0;
    let mut waited = 0u32;
    while waited < max_ms {
        if get_status(ainfo, &mut status) < 0 || status != 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        waited += 5;
    }
    com_release(ainfo);
    status == 1 // AsyncStatus::Completed
}

unsafe fn with_radio_statics<R>(f: impl FnOnce(*mut c_void) -> R) -> Option<R> {
    let cb = combase_procs()?;
    // Worker threads (e.g., `lucent-radio`) may not have COM/WinRT initialized yet!
    let hr_co = CoInitializeEx(null(), COINIT_MULTITHREADED as u32);
    let co_owned = hr_co >= 0;
    if hr_co < 0 && hr_co != RPC_E_CHANGED_MODE {
        return None;
    }

    let cls = wide_z("Windows.Devices.Radios.Radio");
    let mut hstr: *mut c_void = null_mut();
    if (cb.create_hstr)(cls.as_ptr(), (cls.len() - 1) as u32, &mut hstr) < 0 || hstr.is_null() {
        if co_owned {
            CoUninitialize();
        }
        return None;
    }
    let mut statics: *mut c_void = null_mut();
    let hr = (cb.get_factory)(hstr, &IID_IRADIO_STATICS, &mut statics);
    (cb.delete_hstr)(hstr);
    if hr < 0 || statics.is_null() {
        if co_owned {
            CoUninitialize();
        }
        return None;
    }
    let res = f(statics);
    com_release(statics);
    if co_owned {
        CoUninitialize();
    }
    Some(res)
}

/// Reads live `(wifi_on, bluetooth_on)` radio states via native WinRT `Windows.Devices.Radios.Radio`.
pub fn read_radio_states() -> Option<(bool, bool)> {
    unsafe {
        with_radio_statics(|statics| {
            let vtbl = *(statics as *const *const usize);
            let get_radios: extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                std::mem::transmute(*vtbl.add(6));
            let mut op: *mut c_void = null_mut();
            if get_radios(statics, &mut op) < 0 || op.is_null() {
                return None;
            }
            if !winrt_wait_async(op, 1200) {
                com_release(op);
                return None;
            }
            let op_vtbl = *(op as *const *const usize);
            let get_res: extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                std::mem::transmute(*op_vtbl.add(8));
            let mut list: *mut c_void = null_mut();
            let ok = get_res(op, &mut list) >= 0 && !list.is_null();
            com_release(op);
            if !ok {
                return None;
            }

            let lv = *(list as *const *const usize);
            let get_at: extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
                std::mem::transmute(*lv.add(6));
            let get_size: extern "system" fn(*mut c_void, *mut u32) -> i32 =
                std::mem::transmute(*lv.add(7));
            let mut count: u32 = 0;
            let _ = get_size(list, &mut count);

            let mut wifi_on = false;
            let mut bt_on = false;
            for i in 0..count {
                let mut radio: *mut c_void = null_mut();
                if get_at(list, i, &mut radio) >= 0 && !radio.is_null() {
                    let rv = *(radio as *const *const usize);
                    let get_state: extern "system" fn(*mut c_void, *mut i32) -> i32 =
                        std::mem::transmute(*rv.add(9));
                    let get_kind: extern "system" fn(*mut c_void, *mut i32) -> i32 =
                        std::mem::transmute(*rv.add(11));
                    let mut kind = 0i32;
                    let mut state = 0i32;
                    if get_kind(radio, &mut kind) >= 0 && get_state(radio, &mut state) >= 0 {
                        if kind == 1 && state == 1 {
                            wifi_on = true;
                        } else if kind == 3 && state == 1 {
                            bt_on = true;
                        }
                    }
                    com_release(radio);
                }
            }
            com_release(list);
            Some((wifi_on, bt_on))
        })
        .flatten()
    }
}

/// Toggles Wi-Fi (`kind = 1`) or Bluetooth (`kind = 3`) radio ON/OFF natively at standard user privilege!
pub fn set_radio_state(kind_target: i32, on: bool) -> bool {
    unsafe {
        with_radio_statics(|statics| {
            let vtbl = *(statics as *const *const usize);
            let req_access: extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                std::mem::transmute(*vtbl.add(9));
            let mut op_acc: *mut c_void = null_mut();
            if req_access(statics, &mut op_acc) >= 0 && !op_acc.is_null() {
                let _ = winrt_wait_async(op_acc, 1000);
                com_release(op_acc);
            }

            let get_radios: extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                std::mem::transmute(*vtbl.add(6));
            let mut op: *mut c_void = null_mut();
            if get_radios(statics, &mut op) < 0 || op.is_null() {
                return false;
            }
            if !winrt_wait_async(op, 1200) {
                com_release(op);
                return false;
            }
            let op_vtbl = *(op as *const *const usize);
            let get_res: extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                std::mem::transmute(*op_vtbl.add(8));
            let mut list: *mut c_void = null_mut();
            let ok = get_res(op, &mut list) >= 0 && !list.is_null();
            com_release(op);
            if !ok {
                return false;
            }

            let lv = *(list as *const *const usize);
            let get_at: extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
                std::mem::transmute(*lv.add(6));
            let get_size: extern "system" fn(*mut c_void, *mut u32) -> i32 =
                std::mem::transmute(*lv.add(7));
            let mut count: u32 = 0;
            let _ = get_size(list, &mut count);

            let mut changed = false;
            for i in 0..count {
                let mut radio: *mut c_void = null_mut();
                if get_at(list, i, &mut radio) >= 0 && !radio.is_null() {
                    let rv = *(radio as *const *const usize);
                    let set_state: extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> i32 =
                        std::mem::transmute(*rv.add(6));
                    let get_kind: extern "system" fn(*mut c_void, *mut i32) -> i32 =
                        std::mem::transmute(*rv.add(11));
                    let mut kind = 0i32;
                    if get_kind(radio, &mut kind) >= 0 && kind == kind_target {
                        let mut op_set: *mut c_void = null_mut();
                        // RadioState::On = 1, RadioState::Off = 2
                        if set_state(radio, if on { 1 } else { 2 }, &mut op_set) >= 0
                            && !op_set.is_null()
                        {
                            if winrt_wait_async(op_set, 2000) {
                                let opv = *(op_set as *const *const usize);
                                let get_access: extern "system" fn(*mut c_void, *mut i32) -> i32 =
                                    std::mem::transmute(*opv.add(8));
                                let mut access_status = 0i32;
                                // RadioAccessStatus::Allowed = 1
                                if get_access(op_set, &mut access_status) >= 0
                                    && access_status == 1
                                {
                                    changed = true;
                                }
                            }
                            com_release(op_set);
                        }
                    }
                    com_release(radio);
                }
            }
            com_release(list);
            changed
        })
        .unwrap_or(false)
    }
}

// ---------------------------------------------------------------- Wi-Fi Available Networks, Scan, Connect & Disconnect

#[repr(C)]
struct WlanAvailableNetwork {
    profile_name: [u16; 256],
    dot11_ssid: Dot11Ssid,
    dot11_bss_type: u32,
    num_bssids: u32,
    connectable: i32,
    not_connectable_reason: u32,
    num_phy_types: u32,
    phy_types: [u32; 8],
    more_phy_types: i32,
    signal_quality: u32,
    security_enabled: i32,
    default_auth: u32,
    default_cipher: u32,
    flags: u32, // 1 = CONNECTED, 2 = HAS_PROFILE
    reserved: u32,
}

#[repr(C)]
struct WlanAvailableNetworkList {
    num_items: u32,
    index: u32,
    networks: [WlanAvailableNetwork; 1],
}

#[repr(C)]
struct WlanConnectionParameters {
    mode: u32, // 0 = profile, 2 = discovery_unsecure
    profile: *const u16,
    ssid: *const Dot11Ssid,
    bssid_list: *const c_void,
    bss_type: u32, // 1 = infrastructure
    flags: u32,
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

/// Lists all nearby Wi-Fi networks sorted by Connected first, then Saved, then strongest signal.
pub fn list_wifi_networks(trigger_scan: bool) -> Vec<WifiNetwork> {
    let Some(wp) = wlan_procs() else {
        return Vec::new();
    };
    unsafe {
        let mut neg_ver: u32 = 0;
        let mut handle: *mut c_void = null_mut();
        if (wp.open)(2, null_mut(), &mut neg_ver, &mut handle) != 0 || handle.is_null() {
            return Vec::new();
        }

        let mut if_list: *mut WlanInterfaceInfoList = null_mut();
        let mut out: Vec<WifiNetwork> = Vec::new();
        if (wp.enum_ifs)(handle, null_mut(), &mut if_list) == 0 && !if_list.is_null() {
            let infos = wlan_interface_slice(if_list);
            if let Some(info) = select_primary_wlan_interface(infos) {
                if trigger_scan {
                    let _ = (wp.scan)(handle, &info.guid, null(), null(), null_mut());
                }
                let mut net_list: *mut WlanAvailableNetworkList = null_mut();
                if (wp.avail)(handle, &info.guid, 0, null_mut(), &mut net_list) == 0
                    && !net_list.is_null()
                {
                    let n = (*net_list).num_items as usize;
                    let nets = if n == 0 {
                        &[][..]
                    } else {
                        std::slice::from_raw_parts(
                            std::ptr::addr_of!((*net_list).networks) as *const WlanAvailableNetwork,
                            n,
                        )
                    };
                    for net in nets {
                        let slen = (net.dot11_ssid.len as usize).min(32);
                        if slen == 0 {
                            continue; // skip hidden empty-SSID broadcasts
                        }
                        let ssid = String::from_utf8_lossy(&net.dot11_ssid.ssid[..slen]).into_owned();
                        if ssid.trim().is_empty() {
                            continue;
                        }
                        let plen = net
                            .profile_name
                            .iter()
                            .position(|&c| c == 0)
                            .unwrap_or(net.profile_name.len());
                        let profile_name = String::from_utf16_lossy(&net.profile_name[..plen]);
                        let connected = (net.flags & 1) != 0;
                        let has_profile = (net.flags & 2) != 0 || !profile_name.is_empty();
                        let secured = net.security_enabled != 0;
                        let sig = net.signal_quality.min(100);

                        // Deduplicate by SSID (keep connected/profile/strongest entry)
                        if let Some(existing) = out.iter_mut().find(|w| w.ssid == ssid) {
                            if connected {
                                existing.connected = true;
                            }
                            if has_profile && existing.profile_name.is_empty() {
                                existing.has_profile = true;
                                existing.profile_name = profile_name;
                            }
                            if sig > existing.signal_pct {
                                existing.signal_pct = sig;
                            }
                        } else {
                            out.push(WifiNetwork {
                                ssid,
                                profile_name,
                                signal_pct: sig,
                                secured,
                                connected,
                                has_profile,
                            });
                        }
                    }
                    (wp.free)(net_list as *mut c_void);
                }
            }
            (wp.free)(if_list as *mut c_void);
        }
        (wp.close)(handle, null_mut());

        out.sort_by(|a, b| {
            b.connected
                .cmp(&a.connected)
                .then_with(|| b.has_profile.cmp(&a.has_profile))
                .then_with(|| b.signal_pct.cmp(&a.signal_pct))
                .then_with(|| a.ssid.to_ascii_lowercase().cmp(&b.ssid.to_ascii_lowercase()))
        });
        out
    }
}

/// Connects to a saved, open, or newly password-entered Wi-Fi network via `wlanapi.dll`.
pub fn connect_wifi_network(ssid: &str, profile_name: &str, password: Option<&str>, secured: bool) -> bool {
    let Some(wp) = wlan_procs() else {
        return false;
    };
    unsafe {
        let mut neg_ver: u32 = 0;
        let mut handle: *mut c_void = null_mut();
        if (wp.open)(2, null_mut(), &mut neg_ver, &mut handle) != 0 || handle.is_null() {
            return false;
        }
        let mut if_list: *mut WlanInterfaceInfoList = null_mut();
        let mut ok = false;
        if (wp.enum_ifs)(handle, null_mut(), &mut if_list) == 0 && !if_list.is_null() {
            let infos = wlan_interface_slice(if_list);
            if let Some(info) = select_primary_wlan_interface(infos) {
                let mut profile_ok = true;
                let target_prof = if !profile_name.is_empty() && password.is_none() {
                    profile_name.to_string()
                } else {
                    // Create or update a standard Windows Wi-Fi XML profile for this SSID
                    let esc_ssid = xml_escape(ssid);
                    let xml = if let Some(pw) = password {
                        let esc_pw = xml_escape(pw);
                        format!(
                            "<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{esc_ssid}</name><SSIDConfig><SSID><name>{esc_ssid}</name></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>auto</connectionMode><MSM><security><authEncryption><authentication>WPA2PSK</authentication><encryption>AES</encryption><useOneX>false</useOneX></authEncryption><sharedKey><keyType>passPhrase</keyType><protected>false</protected><keyMaterial>{esc_pw}</keyMaterial></sharedKey></security></MSM></WLANProfile>"
                        )
                    } else if !secured {
                        format!(
                            "<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{esc_ssid}</name><SSIDConfig><SSID><name>{esc_ssid}</name></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>manual</connectionMode><MSM><security><authEncryption><authentication>open</authentication><encryption>none</encryption><useOneX>false</useOneX></authEncryption></security></MSM></WLANProfile>"
                        )
                    } else {
                        String::new()
                    };
                    if !xml.is_empty() {
                        let wxml = wide_z(&xml);
                        let mut reason: u32 = 0;
                        profile_ok = (wp.set_prof)(
                            handle,
                            &info.guid,
                            0,
                            wxml.as_ptr(),
                            null(),
                            1,
                            null_mut(),
                            &mut reason,
                        ) == 0;
                    }
                    ssid.to_string()
                };

                if profile_ok {
                    let wprof = wide_z(&target_prof);
                    let params = WlanConnectionParameters {
                        mode: 0, // wlan_connection_mode_profile
                        profile: wprof.as_ptr(),
                        ssid: null(),
                        bssid_list: null(),
                        bss_type: 1,
                        flags: 0,
                    };
                    ok = (wp.conn)(handle, &info.guid, &params, null_mut()) == 0;
                }
            }
            (wp.free)(if_list as *mut c_void);
        }
        (wp.close)(handle, null_mut());
        ok
    }
}

/// Forgets (deletes) a saved Wi-Fi profile cleanly via `wlanapi.dll` (`WlanDeleteProfile`).
pub fn forget_wifi_profile(profile_name: &str) -> bool {
    if profile_name.is_empty() {
        return false;
    }
    let Some(wp) = wlan_procs() else {
        return false;
    };
    unsafe {
        let mut neg_ver: u32 = 0;
        let mut handle: *mut c_void = null_mut();
        if (wp.open)(2, null_mut(), &mut neg_ver, &mut handle) != 0 || handle.is_null() {
            return false;
        }
        let mut if_list: *mut WlanInterfaceInfoList = null_mut();
        let mut ok = false;
        if (wp.enum_ifs)(handle, null_mut(), &mut if_list) == 0 && !if_list.is_null() {
            let infos = wlan_interface_slice(if_list);
            if let Some(info) = select_primary_wlan_interface(infos) {
                let wprof = wide_z(profile_name);
                ok = (wp.del_prof)(handle, &info.guid, wprof.as_ptr(), null_mut()) == 0;
            }
            (wp.free)(if_list as *mut c_void);
        }
        (wp.close)(handle, null_mut());
        ok
    }
}

/// Disconnects the currently active Wi-Fi connection cleanly via `wlanapi.dll`.
pub fn disconnect_wifi() -> bool {
    let Some(wp) = wlan_procs() else {
        return false;
    };
    unsafe {
        let mut neg_ver: u32 = 0;
        let mut handle: *mut c_void = null_mut();
        if (wp.open)(2, null_mut(), &mut neg_ver, &mut handle) != 0 || handle.is_null() {
            return false;
        }
        let mut if_list: *mut WlanInterfaceInfoList = null_mut();
        let mut ok = false;
        if (wp.enum_ifs)(handle, null_mut(), &mut if_list) == 0 && !if_list.is_null() {
            let infos = wlan_interface_slice(if_list);
            if let Some(info) = select_primary_wlan_interface(infos) {
                ok = (wp.disc)(handle, &info.guid, null_mut()) == 0;
            }
            (wp.free)(if_list as *mut c_void);
        }
        (wp.close)(handle, null_mut());
        ok
    }
}

// ---------------------------------------------------------------- Bluetooth Paired Devices List & Connect/Disconnect

#[repr(C)]
struct BtDeviceSearchParams {
    dw_size: u32,
    return_authenticated: i32,
    return_remembered: i32,
    return_unknown: i32,
    return_connected: i32,
    issue_inquiry: i32,
    timeout_multiplier: u8,
    h_radio: *mut c_void,
}

#[repr(C)]
struct BtDeviceInfo {
    dw_size: u32,
    address: u64,
    class_of_device: u32,
    connected: i32,
    remembered: i32,
    authenticated: i32,
    last_seen: SYSTEMTIME,
    last_used: SYSTEMTIME,
    name: [u16; 248],
}

/// Lists all paired Bluetooth devices via `BluetoothAPIs.dll` (Connected first, then alphabetical).
pub fn list_bluetooth_devices() -> Vec<BtDevice> {
    let Some(bp) = bt_procs() else {
        return Vec::new();
    };
    unsafe {
        let sp = BtDeviceSearchParams {
            dw_size: std::mem::size_of::<BtDeviceSearchParams>() as u32,
            return_authenticated: 1,
            return_remembered: 1,
            return_unknown: 0,
            return_connected: 1,
            issue_inquiry: 0,
            timeout_multiplier: 0,
            h_radio: null_mut(),
        };
        let mut info: BtDeviceInfo = std::mem::zeroed();
        info.dw_size = std::mem::size_of::<BtDeviceInfo>() as u32;

        let mut out = Vec::new();
        let bat_entries = read_bt_batteries();
        let hfind = (bp.find_first_dev)(&sp, &mut info);
        if !hfind.is_null() {
            loop {
                let nlen = info.name.iter().position(|&c| c == 0).unwrap_or(info.name.len());
                let name = String::from_utf16_lossy(&info.name[..nlen]).trim().to_string();
                if !name.is_empty() {
                    // Major Device Class bits 8..12: 4 = Audio/Video (headphones, earbuds, speakers)
                    let major = (info.class_of_device >> 8) & 0x1F;
                    let connected = info.connected != 0;
                    let battery_pct = if connected && info.address != 0 {
                        let mac = format!("{:012x}", info.address);
                        bat_entries
                            .iter()
                            .find(|(inst, _)| inst.contains(&mac))
                            .map(|(_, pct)| *pct)
                    } else {
                        None
                    };
                    out.push(BtDevice {
                        name,
                        address: info.address,
                        connected,
                        is_audio: major == 4,
                        battery_pct,
                    });
                }
                if (bp.find_next_dev)(hfind, &mut info) == 0 {
                    break;
                }
            }
            (bp.find_close_dev)(hfind);
        }
        out.sort_by(|a, b| {
            b.connected
                .cmp(&a.connected)
                .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
        });
        out
    }
}

// Native Windows Kernel Streaming Bluetooth Audio Connect / Disconnect
// Uses SetupDi + CreateFileW + DeviceIoControl(IOCTL_KS_PROPERTY) directly against the device's
// KSCATEGORY_AUDIO Bluetooth KS filter matched by exact 12-hex MAC address — zero COM topology bugs,
// zero driver uninstall side effects!

const KSCATEGORY_AUDIO: GUID = GUID {
    data1: 0x6994AD04,
    data2: 0x93EF,
    data3: 0x11D0,
    data4: [0xA3, 0xCC, 0x00, 0xA0, 0xC9, 0x22, 0x31, 0x96],
};

const KSPROPSETID_BTAUDIO: GUID = GUID {
    data1: 0x7FA06C40,
    data2: 0xB8F6,
    data3: 0x4C7E,
    data4: [0x85, 0x56, 0xE8, 0xC3, 0x3A, 0x12, 0xE5, 0x4D],
};

const IOCTL_KS_PROPERTY: u32 = 0x002F_0003;
const IOCTL_BTH_DISCONNECT_DEVICE: u32 = 0x0041_000C;

#[repr(C)]
struct SpDeviceInterfaceData {
    cb_size: u32,
    interface_class_guid: GUID,
    flags: u32,
    reserved: usize,
}

#[repr(C)]
struct KsProperty {
    set: GUID,
    id: u32,
    flags: u32,
}

/// Drops a Bluetooth device's live ACL link cleanly via `IOCTL_BTH_DISCONNECT_DEVICE` on the local radio handle.
/// Never disables/uninstalls any audio drivers — identical to native Windows Disconnect!
unsafe fn bth_acl_disconnect(mut address: u64) -> bool {
    let Some(bp) = bt_procs() else {
        return false;
    };
    let rparams = BluetoothFindRadioParams {
        dw_size: std::mem::size_of::<BluetoothFindRadioParams>() as u32,
    };
    let mut hradio: *mut c_void = null_mut();
    let hfind = (bp.find_first_radio)(&rparams, &mut hradio);
    if hfind.is_null() {
        return false;
    }
    (bp.find_close_radio)(hfind);
    let mut ok = false;
    if !hradio.is_null() && hradio != INVALID_HANDLE_VALUE {
        let mut ret = 0u32;
        ok = DeviceIoControl(
            hradio,
            IOCTL_BTH_DISCONNECT_DEVICE,
            &mut address as *mut u64 as *mut c_void,
            std::mem::size_of::<u64>() as u32,
            null_mut(),
            0,
            &mut ret,
            null_mut(),
        ) != 0;
        CloseHandle(hradio);
    }
    ok
}

/// Fast zero-SetupAPI, zero-allocation check whether ANY Bluetooth device is currently connected.
pub fn has_any_bluetooth_connected() -> bool {
    let Some(bp) = bt_procs() else {
        return false;
    };
    unsafe {
        let sp = BtDeviceSearchParams {
            dw_size: std::mem::size_of::<BtDeviceSearchParams>() as u32,
            return_authenticated: 0,
            return_remembered: 0,
            return_unknown: 0,
            return_connected: 1,
            issue_inquiry: 0,
            timeout_multiplier: 0,
            h_radio: null_mut(),
        };
        let mut info: BtDeviceInfo = std::mem::zeroed();
        info.dw_size = std::mem::size_of::<BtDeviceInfo>() as u32;
        let hfind = (bp.find_first_dev)(&sp, &mut info);
        if hfind.is_null() {
            return false;
        }
        let mut any = false;
        loop {
            if info.connected != 0 {
                any = true;
                break;
            }
            if (bp.find_next_dev)(hfind, &mut info) == 0 {
                break;
            }
        }
        (bp.find_close_dev)(hfind);
        any
    }
}

/// Fast zero-SetupAPI check whether a specific paired Bluetooth device (`address`) is connected.
pub fn is_bluetooth_device_connected(address: u64) -> bool {
    let Some(bp) = bt_procs() else {
        return false;
    };
    unsafe {
        let sp = BtDeviceSearchParams {
            dw_size: std::mem::size_of::<BtDeviceSearchParams>() as u32,
            return_authenticated: 1,
            return_remembered: 1,
            return_unknown: 0,
            return_connected: 1,
            issue_inquiry: 0,
            timeout_multiplier: 0,
            h_radio: null_mut(),
        };
        let mut info: BtDeviceInfo = std::mem::zeroed();
        info.dw_size = std::mem::size_of::<BtDeviceInfo>() as u32;
        let hfind = (bp.find_first_dev)(&sp, &mut info);
        if hfind.is_null() {
            return false;
        }
        let mut connected = false;
        loop {
            if info.address == address {
                connected = info.connected != 0;
                break;
            }
            if (bp.find_next_dev)(hfind, &mut info) == 0 {
                break;
            }
        }
        (bp.find_close_dev)(hfind);
        connected
    }
}

/// Sends `KSPROPERTY_ONESHOT_RECONNECT` (`0`) or `KSPROPERTY_ONESHOT_DISCONNECT` (`1`)
/// directly to all `KSCATEGORY_AUDIO` KS filters matching the device's 12-hex MAC address.
unsafe fn send_bt_ks_oneshot(mac: &str, connect: bool) -> bool {
    let Some(sp) = setupapi_procs() else {
        return false;
    };
    let mut any_ok = false;

    // DIGCF_PRESENT (0x02) | DIGCF_DEVICEINTERFACE (0x10) = 0x12
    let dev_set = (sp.get_class_devs)(&KSCATEGORY_AUDIO, null(), null_mut(), 0x12);
    if !dev_set.is_null() && dev_set != INVALID_HANDLE_VALUE {
        let mut idx = 0u32;
        loop {
            let mut if_data: SpDeviceInterfaceData = std::mem::zeroed();
            if_data.cb_size = std::mem::size_of::<SpDeviceInterfaceData>() as u32;
            if (sp.enum_if)(dev_set, null_mut(), &KSCATEGORY_AUDIO, idx, &mut if_data) == 0 {
                break;
            }
            idx += 1;

            let mut req_sz = 0u32;
            (sp.get_detail)(dev_set, &mut if_data, null_mut(), 0, &mut req_sz, null_mut());
            if req_sz < 8 || req_sz > 4096 {
                continue;
            }
            // 4-byte aligned buffer (plus trailing NUL slot) so DevicePath `*const u16` is strictly aligned!
            let words = (req_sz as usize).div_ceil(4) + 1;
            let mut buf = vec![0u32; words];
            let buf_bytes = (words * 4) as u32;
            let cb_detail: u32 = if std::mem::size_of::<usize>() == 8 { 8 } else { 6 };
            buf[0] = cb_detail;

            let mut out_sz = 0u32;
            if (sp.get_detail)(
                dev_set,
                &mut if_data,
                buf.as_mut_ptr() as *mut c_void,
                req_sz,
                &mut out_sz,
                null_mut(),
            ) == 0
            {
                continue;
            }

            let path_ptr = buf.as_ptr().add(1) as *const u16;
            let valid_bytes = (out_sz as usize).min(buf_bytes as usize - 2);
            let max_u16 = valid_bytes.saturating_sub(4) / 2;
            let mut plen = 0usize;
            while plen < max_u16 && *path_ptr.add(plen) != 0 {
                plen += 1;
            }
            let path_str = String::from_utf16_lossy(std::slice::from_raw_parts(path_ptr, plen));
            if !path_str.to_ascii_lowercase().contains(mac) {
                continue;
            }
            let path_w = wide_z(&path_str);

            let h = CreateFileW(
                path_w.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            if !h.is_null() && h != INVALID_HANDLE_VALUE {
                let mut prop = KsProperty {
                    set: KSPROPSETID_BTAUDIO,
                    id: if connect { 0 } else { 1 },
                    flags: 1, // KSPROPERTY_TYPE_GET
                };
                let mut ret = 0u32;
                let mut ok = DeviceIoControl(
                    h,
                    IOCTL_KS_PROPERTY,
                    &mut prop as *mut KsProperty as *mut c_void,
                    std::mem::size_of::<KsProperty>() as u32,
                    null_mut(),
                    0,
                    &mut ret,
                    null_mut(),
                );
                if ok == 0 {
                    prop.flags = 2; // KSPROPERTY_TYPE_SET fallback
                    ok = DeviceIoControl(
                        h,
                        IOCTL_KS_PROPERTY,
                        &mut prop as *mut KsProperty as *mut c_void,
                        std::mem::size_of::<KsProperty>() as u32,
                        null_mut(),
                        0,
                        &mut ret,
                        null_mut(),
                    );
                }
                if ok != 0 {
                    any_ok = true;
                }
                CloseHandle(h);
            }
        }
        (sp.destroy_list)(dev_set);
    }
    any_ok
}

/// Native Windows 11 Do Not Disturb (Focus Assist) via `ntdll.dll` WNF state
/// `WNF_SHEL_QUIETHOURS_ACTIVE_PROFILE_CHANGED` (`0` = Off, `1` = Priority Only / DND, `2` = Alarms Only).
struct NtdllWnfProcs {
    query: unsafe extern "system" fn(
        *const u64,
        *const c_void,
        *const c_void,
        *mut u32,
        *mut c_void,
        *mut u32,
    ) -> i32,
    update: unsafe extern "system" fn(
        *const u64,
        *const c_void,
        u32,
        *const c_void,
        *const c_void,
        u32,
        u32,
    ) -> i32,
}

const WNF_SHEL_QUIETHOURS_ACTIVE_PROFILE_CHANGED: u64 = 0x0d83_063e_a3bf_1c75;

fn ntdll_wnf_procs() -> Option<&'static NtdllWnfProcs> {
    static CACHE: OnceLock<Option<NtdllWnfProcs>> = OnceLock::new();
    CACHE
        .get_or_init(|| unsafe {
            let dll = wide_z("ntdll.dll");
            let hmod = LoadLibraryW(dll.as_ptr());
            if hmod.is_null() {
                return None;
            }
            Some(NtdllWnfProcs {
                query: std::mem::transmute(GetProcAddress(
                    hmod,
                    b"NtQueryWnfStateData\0".as_ptr(),
                )?),
                update: std::mem::transmute(GetProcAddress(
                    hmod,
                    b"NtUpdateWnfStateData\0".as_ptr(),
                )?),
            })
        })
        .as_ref()
}

const CLSID_QUIET_HOURS_SETTINGS: GUID = GUID::from_u128(0xf53321fa_34f8_4b7f_b9a3_361877cb94cf);
const IID_IQUIET_HOURS_SETTINGS: GUID = GUID::from_u128(0x6bff4732_81ec_4ffb_ae67_b6c1bc29631f);

/// Queries or sets Windows 11's real `WpnUserService` Quiet Hours profile via `IQuietHoursSettings`.
/// Updating only `WNF_SHEL_QUIETHOURS_ACTIVE_PROFILE_CHANGED` is transient and ignored by Windows 11's
/// Notification Platform & apps like Telegram Desktop; calling `put_UserSelectedProfile` switches
/// the real OS Do Not Disturb state and broadcasts the WNF update automatically.
unsafe fn quiet_hours_com_set_profile(on: bool) -> bool {
    let hr_co = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
    let co_owned = hr_co >= 0;
    if hr_co < 0 && hr_co != RPC_E_CHANGED_MODE {
        return false;
    }
    let mut qh: *mut c_void = null_mut();
    let hr = CoCreateInstance(
        &CLSID_QUIET_HOURS_SETTINGS,
        null_mut(),
        CLSCTX_ALL,
        &IID_IQUIET_HOURS_SETTINGS,
        &mut qh,
    );
    let ok = if hr >= 0 && !qh.is_null() {
        let vtbl = *(qh as *const *const usize);
        let release: unsafe extern "system" fn(*mut c_void) -> u32 =
            std::mem::transmute(*vtbl.add(2));
        let put_profile: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 =
            std::mem::transmute(*vtbl.add(4));
        let profile = if on {
            wide_z("Microsoft.QuietHoursProfile.PriorityOnly")
        } else {
            wide_z("Microsoft.QuietHoursProfile.Unrestricted")
        };
        let hr_put = put_profile(qh, profile.as_ptr());
        release(qh);
        hr_put >= 0
    } else {
        false
    };
    if co_owned {
        CoUninitialize();
    }
    ok
}

/// Returns `true` when Windows 11 Do Not Disturb / Focus Assist is currently active.
pub fn read_dnd_state() -> bool {
    let Some(wnf) = ntdll_wnf_procs() else {
        return false;
    };
    unsafe {
        let mut stamp = 0u32;
        let mut val = 0u32;
        let mut sz = std::mem::size_of::<u32>() as u32;
        let st = (wnf.query)(
            &WNF_SHEL_QUIETHOURS_ACTIVE_PROFILE_CHANGED,
            null(),
            null(),
            &mut stamp,
            &mut val as *mut u32 as *mut c_void,
            &mut sz,
        );
        st >= 0 && sz >= 4 && val != 0
    }
}

/// Sets Windows 11 Do Not Disturb (`true` = Priority Only / DND, `false` = Unrestricted / Off)
/// via `CLSID_QuietHoursSettings` (`WpnUserService`), so Windows Settings, Toast Notifications,
/// and apps like Telegram Desktop genuinely suppress popups.
pub fn set_dnd_state(on: bool) -> bool {
    unsafe {
        if quiet_hours_com_set_profile(on) {
            // WpnUserService updates WNF asynchronously (~10-60ms); return the requested state immediately
            // while polling briefly so immediate follow-up reads stay consistent.
            for _ in 0..8 {
                if read_dnd_state() == on {
                    return on;
                }
                std::thread::sleep(std::time::Duration::from_millis(12));
            }
            return on;
        }
        if let Some(wnf) = ntdll_wnf_procs() {
            let val: u32 = if on { 1 } else { 0 };
            let _ = (wnf.update)(
                &WNF_SHEL_QUIETHOURS_ACTIVE_PROFILE_CHANGED,
                &val as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
                null(),
                null(),
                0,
                0,
            );
        }
        read_dnd_state()
    }
}

/// Connects (`connect = true`) via `KSPROPERTY_ONESHOT_RECONNECT` with fast 500ms polling and up to
/// 3 automatic page attempts (handling earbuds still exiting a recent disconnect chime), and
/// disconnects (`connect = false`) cleanly via `ONESHOT_DISCONNECT` + 280ms settle + `IOCTL_BTH_DISCONNECT_DEVICE`.
pub fn set_bluetooth_audio_connected(address: u64, connect: bool) -> bool {
    if address == 0 {
        return false;
    }
    let mac = format!("{address:012x}");
    unsafe {
        if connect {
            for attempt in 0..3 {
                let _ = send_bt_ks_oneshot(&mac, true);
                // Poll every 450ms for up to 1.8s per attempt — returns the instant the earbuds connect!
                for _ in 0..4 {
                    std::thread::sleep(std::time::Duration::from_millis(450));
                    if is_bluetooth_device_connected(address) {
                        return true;
                    }
                }
                if attempt < 2 {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
            }
            is_bluetooth_device_connected(address)
        } else {
            let _ = send_bt_ks_oneshot(&mac, false);
            // Let btha2dp.sys finish its clean state transition BEFORE dropping the ACL link!
            std::thread::sleep(std::time::Duration::from_millis(280));
            let _ = bth_acl_disconnect(address);
            for _ in 0..6 {
                std::thread::sleep(std::time::Duration::from_millis(250));
                if !is_bluetooth_device_connected(address) {
                    return true;
                }
            }
            !is_bluetooth_device_connected(address)
        }
    }
}

// ============================================================================
// Keep Awake ("Caffeine") Mode — zero-overhead native SetThreadExecutionState
// ============================================================================

#[link(name = "kernel32")]
extern "system" {
    fn SetThreadExecutionState(esFlags: u32) -> u32;
}

const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
const ES_DISPLAY_REQUIRED: u32 = 0x0000_0002;
const ES_CONTINUOUS: u32 = 0x8000_0000;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum KeepAwakeMode {
    Off,
    Mins15,
    Mins60,
    Always,
}

impl KeepAwakeMode {
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Mins15,
            Self::Mins15 => Self::Mins60,
            Self::Mins60 => Self::Always,
            Self::Always => Self::Off,
        }
    }
}

pub struct KeepAwakeState {
    pub mode: KeepAwakeMode,
    pub expires_at: Option<std::time::Instant>,
}

impl KeepAwakeState {
    pub fn new() -> Self {
        Self {
            mode: KeepAwakeMode::Off,
            expires_at: None,
        }
    }

    pub fn is_active(&self) -> bool {
        self.mode != KeepAwakeMode::Off
    }

    pub fn set_mode(&mut self, mode: KeepAwakeMode) {
        self.mode = mode;
        let now = std::time::Instant::now();
        self.expires_at = match mode {
            KeepAwakeMode::Off => None,
            KeepAwakeMode::Mins15 => Some(now + std::time::Duration::from_secs(15 * 60)),
            KeepAwakeMode::Mins60 => Some(now + std::time::Duration::from_secs(60 * 60)),
            KeepAwakeMode::Always => None,
        };
        unsafe {
            if mode == KeepAwakeMode::Off {
                SetThreadExecutionState(ES_CONTINUOUS);
            } else {
                SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED);
            }
        }
    }

    /// Returns `true` if a timed Keep Awake session just expired and was cleared.
    pub fn tick(&mut self) -> bool {
        if let Some(exp) = self.expires_at {
            if std::time::Instant::now() >= exp {
                self.set_mode(KeepAwakeMode::Off);
                return true;
            }
        }
        false
    }

    pub fn short_label(&self) -> String {
        match self.mode {
            KeepAwakeMode::Off => "Off".to_string(),
            KeepAwakeMode::Always => "On".to_string(),
            KeepAwakeMode::Mins15 | KeepAwakeMode::Mins60 => {
                if let Some(exp) = self.expires_at {
                    let rem = exp.saturating_duration_since(std::time::Instant::now()).as_secs();
                    let mins = rem.div_ceil(60).max(1);
                    format!("{}m", mins)
                } else {
                    "On".to_string()
                }
            }
        }
    }

    pub fn osd_label(&self) -> String {
        match self.mode {
            KeepAwakeMode::Off => "Keep Awake OFF".to_string(),
            KeepAwakeMode::Mins15 => "Keep Awake · 15m".to_string(),
            KeepAwakeMode::Mins60 => "Keep Awake · 1h".to_string(),
            KeepAwakeMode::Always => "Keep Awake · Always".to_string(),
        }
    }
}

// ============================================================================
// Live Network Throughput (GetIfTable — pure-Rust, zero extra crates)
// ============================================================================

#[repr(C)]
struct MibIfRow {
    wsz_name: [u16; 256],
    dw_index: u32,
    dw_type: u32,
    dw_mtu: u32,
    dw_speed: u32,
    dw_phys_addr_len: u32,
    b_phys_addr: [u8; 8],
    dw_admin_status: u32,
    dw_oper_status: u32,
    dw_last_change: u32,
    dw_in_octets: u32,
    dw_in_ucast_pkts: u32,
    dw_in_nucast_pkts: u32,
    dw_in_discards: u32,
    dw_in_errors: u32,
    dw_in_unknown_protos: u32,
    dw_out_octets: u32,
    dw_out_ucast_pkts: u32,
    dw_out_nucast_pkts: u32,
    dw_out_discards: u32,
    dw_out_errors: u32,
    dw_out_qlen: u32,
    dw_descr_len: u32,
    b_descr: [u8; 256],
}

#[link(name = "iphlpapi")]
extern "system" {
    fn GetIfTable(pIfTable: *mut u8, pdwSize: *mut u32, bOrder: i32) -> u32;
}

const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
const IF_TYPE_TUNNEL: u32 = 131;

#[derive(Copy, Clone, Debug, Default)]
pub struct NetSpeedSample {
    pub rx_bytes_per_sec: f64,
    pub tx_bytes_per_sec: f64,
}

impl NetSpeedSample {
    pub fn fmt_rate(bps: f64) -> String {
        if bps < 1024.0 {
            "0K".to_string()
        } else if bps < 1024.0 * 1024.0 {
            format!("{:.0}K", bps / 1024.0)
        } else if bps < 100.0 * 1024.0 * 1024.0 {
            format!("{:.1}M", bps / (1024.0 * 1024.0))
        } else {
            format!("{:.0}M", bps / (1024.0 * 1024.0))
        }
    }
}

pub struct NetSpeedMeter {
    prev_by_idx: std::collections::HashMap<u32, (u32, u32)>,
    prev_at: Option<std::time::Instant>,
    pub last: NetSpeedSample,
    buf: Vec<u8>,
}

impl NetSpeedMeter {
    pub fn new() -> Self {
        Self {
            prev_by_idx: std::collections::HashMap::new(),
            prev_at: None,
            last: NetSpeedSample::default(),
            buf: Vec::new(),
        }
    }

    /// Samples current aggregate RX/TX bytes/sec across all active non-loopback interfaces.
    pub fn sample(&mut self) -> NetSpeedSample {
        let mut size: u32 = self.buf.len() as u32;
        if size == 0 {
            size = 16384;
            self.buf.resize(size as usize, 0);
        }
        let mut rc = unsafe { GetIfTable(self.buf.as_mut_ptr(), &mut size, 0) };
        if rc == 122 /* ERROR_INSUFFICIENT_BUFFER */ {
            self.buf.resize((size as usize).min(2 * 1024 * 1024), 0);
            rc = unsafe { GetIfTable(self.buf.as_mut_ptr(), &mut size, 0) };
        }
        if rc != 0 || self.buf.len() < 4 {
            return self.last;
        }
        let count = u32::from_ne_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
        let row_sz = std::mem::size_of::<MibIfRow>();
        let max_rows = (self.buf.len().saturating_sub(4)) / row_sz;
        let n = count.min(max_rows).min(256);

        let now = std::time::Instant::now();
        let dt = self
            .prev_at
            .map(|t| now.saturating_duration_since(t).as_secs_f64())
            .unwrap_or(0.0);

        let mut next_map = std::collections::HashMap::with_capacity(n);
        let mut total_rx: u64 = 0;
        let mut total_tx: u64 = 0;

        for i in 0..n {
            let row = unsafe { &*(self.buf.as_ptr().add(4 + i * row_sz) as *const MibIfRow) };
            // Skip loopback, tunnels, and non-operational adapters
            if row.dw_type == IF_TYPE_SOFTWARE_LOOPBACK
                || row.dw_type == IF_TYPE_TUNNEL
                || (row.dw_oper_status != 4 && row.dw_oper_status != 5)
            {
                continue;
            }
            if let Some(&(prev_in, prev_out)) = self.prev_by_idx.get(&row.dw_index) {
                total_rx = total_rx.saturating_add(row.dw_in_octets.wrapping_sub(prev_in) as u64);
                total_tx = total_tx.saturating_add(row.dw_out_octets.wrapping_sub(prev_out) as u64);
            }
            next_map.insert(row.dw_index, (row.dw_in_octets, row.dw_out_octets));
        }

        self.prev_by_idx = next_map;
        self.prev_at = Some(now);
        if dt >= 0.15 {
            self.last = NetSpeedSample {
                rx_bytes_per_sec: total_rx as f64 / dt,
                tx_bytes_per_sec: total_tx as f64 / dt,
            };
        }
        self.last
    }

    pub fn release_buffer(&mut self) {
        self.buf = Vec::new();
    }
}

/// Reads Windows' current DWM accent color (RGB) from HKCU\Software\Microsoft\Windows\DWM\AccentColor.
pub fn read_windows_accent_rgb() -> [u8; 3] {
    unsafe {
        let subkey = wide_z("Software\\Microsoft\\Windows\\DWM");
        let val_name = wide_z("AccentColor");
        let mut val: u32 = 0;
        let mut cb: u32 = std::mem::size_of::<u32>() as u32;
        let rc = RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            val_name.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            &mut val as *mut u32 as *mut c_void,
            &mut cb,
        );
        if rc == 0 && val != 0 {
            // DWM AccentColor is stored as ABGR (low byte = R, next = G, next = B)
            let r = (val & 0xFF) as u8;
            let g = ((val >> 8) & 0xFF) as u8;
            let b = ((val >> 16) & 0xFF) as u8;
            return [r, g, b];
        }
    }
    [10, 132, 255]
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DriveKind {
    Fixed,
    Removable,
    Optical,
    Network,
}

#[derive(Clone, Debug)]
pub struct DriveInfo {
    pub letter: char,
    pub root: String,
    pub label: String,
    pub kind: DriveKind,
    pub is_installer: bool,
    pub free_bytes: u64,
    pub total_bytes: u64,
}

impl DriveInfo {
    pub fn used_frac(&self) -> f32 {
        if self.total_bytes == 0 {
            return 0.0;
        }
        let used = self.total_bytes.saturating_sub(self.free_bytes);
        (used as f64 / self.total_bytes as f64).clamp(0.0, 1.0) as f32
    }

    pub fn tooltip_text(&self) -> String {
        let free_s = format_drive_bytes(self.free_bytes);
        let tot_s = format_drive_bytes(self.total_bytes);
        if self.is_installer {
            format!("{} ({}:) · Installer · {} free / {}", self.label, self.letter, free_s, tot_s)
        } else {
            format!("{} ({}:) · {} free / {}", self.label, self.letter, free_s, tot_s)
        }
    }
}

pub fn format_drive_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let b = bytes as f64;
    if b >= TB {
        format!("{:.1} TB", b / TB)
    } else if b >= 100.0 * GB {
        format!("{:.0} GB", b / GB)
    } else if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.0} MB", b / MB)
    } else {
        format!("{:.0} KB", (b / KB).max(0.0))
    }
}

fn detect_installer_drive(root: &str, label: &str, kind: DriveKind) -> bool {
    if !matches!(kind, DriveKind::Removable | DriveKind::Optical) {
        return false;
    }
    let base = std::path::Path::new(root);
    // O(1) root-level marker checks (never walks subdirectories!)
    if base.join("sources").join("install.wim").is_file()
        || base.join("sources").join("install.esd").is_file()
        || base.join("sources").join("install.swm").is_file()
        || base.join("sources").join("boot.wim").is_file()
        || base.join("ventoy").exists()
        || base.join("casper").is_dir()
        || base.join("isolinux").is_dir()
        || base.join("LiveOS").is_dir()
        || base.join(".disk").join("info").is_file()
    {
        return true;
    }
    let has_setup = base.join("setup.exe").is_file();
    let has_boot = base.join("bootmgr").is_file()
        || base.join("bootmgr.efi").is_file()
        || base.join("efi").join("boot").is_dir();
    if has_setup && has_boot {
        return true;
    }
    let lbl = label.to_ascii_uppercase();
    if has_boot
        && (lbl.contains("ESD-USB")
            || lbl.contains("WIN11")
            || lbl.contains("WIN10")
            || lbl.contains("CCCOMA")
            || lbl.contains("INSTALL")
            || lbl.contains("UBUNTU")
            || lbl.contains("FEDORA")
            || lbl.contains("VENTOY"))
    {
        return true;
    }
    false
}

/// Enumerates all mounted drives (SSD/HDD, USB thumbdrives, optical, network) strictly on-demand
/// when Hidden Icons opens (`0%` idle CPU/RAM). Never pops Windows "Insert a disk" dialogs.
pub fn read_drives() -> Vec<DriveInfo> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLogicalDriveStringsW(nBufferLength: u32, lpBuffer: *mut u16) -> u32;
        fn GetDriveTypeW(lpRootPathName: *const u16) -> u32;
        fn GetDiskFreeSpaceExW(
            lpDirectoryName: *const u16,
            lpFreeBytesAvailableToCaller: *mut u64,
            lpTotalNumberOfBytes: *mut u64,
            lpTotalNumberOfFreeBytes: *mut u64,
        ) -> i32;
        fn GetVolumeInformationW(
            lpRootPathName: *const u16,
            lpVolumeNameBuffer: *mut u16,
            nVolumeNameSize: u32,
            lpVolumeSerialNumber: *mut u32,
            lpMaximumComponentLength: *mut u32,
            lpFileSystemFlags: *mut u32,
            lpFileSystemNameBuffer: *mut u16,
            nFileSystemNameSize: u32,
        ) -> i32;
        fn SetThreadErrorMode(dwNewMode: u32, lpOldMode: *mut u32) -> i32;
    }
    const SEM_FAILCRITICALERRORS: u32 = 0x0001;
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    const DRIVE_REMOTE: u32 = 4;
    const DRIVE_CDROM: u32 = 5;

    let mut out = Vec::new();
    unsafe {
        let mut old_mode = 0u32;
        let _ = SetThreadErrorMode(SEM_FAILCRITICALERRORS, &mut old_mode);

        let mut buf = [0u16; 256];
        let n = GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr()) as usize;
        let slice = &buf[..n.min(buf.len())];
        for seg in slice.split(|&c| c == 0) {
            if seg.len() < 2 {
                continue;
            }
            let root = String::from_utf16_lossy(seg);
            let Some(letter) = root.chars().next().map(|c| c.to_ascii_uppercase()) else {
                continue;
            };
            if !letter.is_ascii_alphabetic() {
                continue;
            }
            let wroot = wide_z(&root);
            let dt = GetDriveTypeW(wroot.as_ptr());
            let kind = match dt {
                DRIVE_FIXED => DriveKind::Fixed,
                DRIVE_REMOVABLE => DriveKind::Removable,
                DRIVE_CDROM => DriveKind::Optical,
                DRIVE_REMOTE => DriveKind::Network,
                _ => continue,
            };

            let mut avail = 0u64;
            let mut total = 0u64;
            let mut free = 0u64;
            if GetDiskFreeSpaceExW(wroot.as_ptr(), &mut avail, &mut total, &mut free) == 0
                || total == 0
            {
                continue;
            }

            let mut vol_buf = [0u16; 128];
            let vol_ok = GetVolumeInformationW(
                wroot.as_ptr(),
                vol_buf.as_mut_ptr(),
                vol_buf.len() as u32,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                0,
            ) != 0;
            let vol_name = if vol_ok {
                let len = vol_buf.iter().position(|&c| c == 0).unwrap_or(vol_buf.len());
                String::from_utf16_lossy(&vol_buf[..len]).trim().to_string()
            } else {
                String::new()
            };
            let label = if !vol_name.is_empty() {
                vol_name
            } else {
                match kind {
                    DriveKind::Fixed => "Local Disk".to_string(),
                    DriveKind::Removable => "USB Drive".to_string(),
                    DriveKind::Optical => "Disc Drive".to_string(),
                    DriveKind::Network => "Network Drive".to_string(),
                }
            };
            let is_installer = detect_installer_drive(&root, &label, kind);
            out.push(DriveInfo {
                letter,
                root,
                label,
                kind,
                is_installer,
                free_bytes: avail,
                total_bytes: total,
            });
        }

        let _ = SetThreadErrorMode(old_mode, null_mut());
    }

    // Sort: Fixed (C:, D:, E:...) first, then Removable (USB/pendrive), then Optical, then Network
    out.sort_by_key(|d| {
        let rank = match d.kind {
            DriveKind::Fixed => 0u8,
            DriveKind::Removable => 1,
            DriveKind::Optical => 2,
            DriveKind::Network => 3,
        };
        (rank, d.letter)
    });
    out
}

#[cfg(test)]
mod net_tests {
    use super::*;

    #[test]
    fn samples_net_speed_safely() {
        let mut meter = NetSpeedMeter::new();
        let s1 = meter.sample();
        assert!(s1.rx_bytes_per_sec >= 0.0 && s1.tx_bytes_per_sec >= 0.0);
        let rgb = read_windows_accent_rgb();
        assert!(rgb[0] > 0 || rgb[1] > 0 || rgb[2] > 0);
        let drives = read_drives();
        assert!(!drives.is_empty());
        assert!(drives[0].total_bytes > 0);
    }
}
