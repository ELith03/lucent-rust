//! Pure-Rust Windows 11 System Health & Smart Optimizer Engine.
//! Zero extra crates (`windows-sys` only), zero Admin/UAC required, 0% idle CPU:
//! - Windows 11 3-way Power Mode Overlay (`PowerSetActiveOverlayScheme`)
//! - Single-syscall system-wide process telemetry (`NtQuerySystemInformation(5)`) with exact
//!   Task Manager `PrivateWorkingSetSize` + live delta CPU % (sees SYSTEM/elevated hogs too!)
//! - Honest Physical RAM + Commit Charge health (`K32GetPerformanceInfo` + `GlobalMemoryStatusEx`)
//! - State-preserving background EcoQoS (`GetProcessInformation` + `SetProcessInformation`)
//!   with full foreground-tree, UWP `ApplicationFrameHost`, WASAPI active audio, and self-managed
//!   process protection + exact original state restoration on focus & exit
//! - Selective idle background working-set trim (60s cooldown) & opt-in >24h `%TEMP%` cleanup

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{CloseHandle, BOOL, FILETIME, HWND, LPARAM};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::ProcessStatus::{K32GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows_sys::Win32::System::SystemInformation::{
    GetSystemInfo, GlobalMemoryStatusEx, MEMORYSTATUSEX, SYSTEM_INFO,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetPriorityClass, GetProcessInformation, GetProcessTimes, OpenProcess,
    ProcessPowerThrottling, SetPriorityClass, SetProcessInformation, SetProcessWorkingSetSize,
    ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, HIGH_PRIORITY_CLASS,
    IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
    PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION,
    PROCESS_SET_QUOTA, REALTIME_PRIORITY_CLASS,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GetClassNameW, GetWindowThreadProcessId, IsWindowVisible,
    PostMessageW, SC_CLOSE, WM_SYSCOMMAND,
};

use crate::apps::wide;

// ---------------------------------------------------------------- Power Mode Overlays (powrprof.dll)

const GUID_OVERLAY_EFFICIENCY: GUID = GUID {
    data1: 0x961cc777,
    data2: 0x2547,
    data3: 0x4f9d,
    data4: [0x81, 0x74, 0x7d, 0x86, 0x18, 0x1b, 0x8a, 0x7a],
};
const GUID_OVERLAY_BALANCED: GUID = GUID {
    data1: 0,
    data2: 0,
    data3: 0,
    data4: [0; 8],
};
const GUID_OVERLAY_PERFORMANCE: GUID = GUID {
    data1: 0xded574b5,
    data2: 0x45a0,
    data3: 0x4f42,
    data4: [0x87, 0x37, 0x46, 0x34, 0x5c, 0x09, 0xc2, 0x38],
};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PowerMode {
    Efficiency,
    Balanced,
    Performance,
}

impl PowerMode {
    pub fn from_guid(g: &GUID) -> Self {
        if guid_eq(g, &GUID_OVERLAY_EFFICIENCY) {
            Self::Efficiency
        } else if guid_eq(g, &GUID_OVERLAY_PERFORMANCE) {
            Self::Performance
        } else {
            Self::Balanced
        }
    }

    pub fn to_guid(self) -> GUID {
        match self {
            Self::Efficiency => GUID_OVERLAY_EFFICIENCY,
            Self::Balanced => GUID_OVERLAY_BALANCED,
            Self::Performance => GUID_OVERLAY_PERFORMANCE,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Efficiency => "Efficiency",
            Self::Balanced => "Balanced",
            Self::Performance => "Performance",
        }
    }
}

fn guid_eq(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

struct PowrOverlayProcs {
    get_actual: unsafe extern "system" fn(*mut GUID) -> u32,
    get_effective: unsafe extern "system" fn(*mut GUID) -> u32,
    set_active: unsafe extern "system" fn(*const GUID) -> u32,
}

fn powr_overlay_procs() -> Option<&'static PowrOverlayProcs> {
    static PROCS: OnceLock<Option<PowrOverlayProcs>> = OnceLock::new();
    PROCS
        .get_or_init(|| unsafe {
            let dll = wide("powrprof.dll");
            let h = LoadLibraryW(dll.as_ptr());
            if h.is_null() {
                return None;
            }
            let p1 = GetProcAddress(h, b"PowerGetActualOverlayScheme\0".as_ptr())?;
            let p2 = GetProcAddress(h, b"PowerGetEffectiveOverlayScheme\0".as_ptr())?;
            let p3 = GetProcAddress(h, b"PowerSetActiveOverlayScheme\0".as_ptr())?;
            Some(PowrOverlayProcs {
                get_actual: std::mem::transmute(p1),
                get_effective: std::mem::transmute(p2),
                set_active: std::mem::transmute(p3),
            })
        })
        .as_ref()
}

/// Returns `(actual_user_mode, effective_mode)` — differs when Energy Saver overrides to Efficiency.
pub fn read_power_mode() -> (PowerMode, PowerMode) {
    let Some(p) = powr_overlay_procs() else {
        return (PowerMode::Balanced, PowerMode::Balanced);
    };
    unsafe {
        let mut g_act = GUID_OVERLAY_BALANCED;
        let mut g_eff = GUID_OVERLAY_BALANCED;
        let act = if (p.get_actual)(&mut g_act) == 0 {
            PowerMode::from_guid(&g_act)
        } else {
            PowerMode::Balanced
        };
        let eff = if (p.get_effective)(&mut g_eff) == 0 {
            PowerMode::from_guid(&g_eff)
        } else {
            act
        };
        (act, eff)
    }
}

pub fn set_power_mode(mode: PowerMode) -> bool {
    let Some(p) = powr_overlay_procs() else {
        return false;
    };
    unsafe {
        let g = mode.to_guid();
        (p.set_active)(&g) == 0
    }
}

// ---------------------------------------------------------------- Memory & Commit Health

#[derive(Copy, Clone, Debug, Default)]
pub struct MemHealth {
    pub phys_used_gb: f32,
    pub phys_total_gb: f32,
    pub phys_pct: u32,
    pub commit_used_gb: f32,
    pub commit_limit_gb: f32,
    pub commit_pct: u32,
}

pub fn read_mem_health() -> MemHealth {
    unsafe {
        let mut ms: MEMORYSTATUSEX = std::mem::zeroed();
        ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        let mut out = MemHealth::default();
        if GlobalMemoryStatusEx(&mut ms) != 0 && ms.ullTotalPhys > 0 {
            let total = ms.ullTotalPhys as f64;
            let used = (ms.ullTotalPhys.saturating_sub(ms.ullAvailPhys)) as f64;
            out.phys_total_gb = (total / (1024.0 * 1024.0 * 1024.0)) as f32;
            out.phys_used_gb = (used / (1024.0 * 1024.0 * 1024.0)) as f32;
            out.phys_pct = ms.dwMemoryLoad.min(100);
        }
        let mut pi: PERFORMANCE_INFORMATION = std::mem::zeroed();
        pi.cb = std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32;
        if K32GetPerformanceInfo(&mut pi, pi.cb) != 0 && pi.CommitLimit > 0 && pi.PageSize > 0 {
            let page = pi.PageSize as f64;
            let used_b = (pi.CommitTotal as f64) * page;
            let lim_b = (pi.CommitLimit as f64) * page;
            out.commit_used_gb = (used_b / (1024.0 * 1024.0 * 1024.0)) as f32;
            out.commit_limit_gb = (lim_b / (1024.0 * 1024.0 * 1024.0)) as f32;
            out.commit_pct = ((used_b / lim_b) * 100.0).round().clamp(0.0, 100.0) as u32;
        }
        out
    }
}

// ---------------------------------------------------------------- Single-Syscall Process Telemetry (NtQuerySystemInformation)

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *const u16,
}

/// Exact 64-bit Windows `SYSTEM_PROCESS_INFORMATION` prefix (`0x68` bytes).
#[repr(C)]
struct SystemProcessInformation {
    next_entry_offset: u32,
    number_of_threads: u32,
    working_set_private_size: i64,
    hard_fault_count: u32,
    number_of_threads_high_watermark: u32,
    cycle_time: u64,
    create_time: i64,
    user_time: i64,
    kernel_time: i64,
    image_name: UnicodeString,
    base_priority: i32,
    unique_process_id: usize,
    inherited_from_unique_process_id: usize,
    handle_count: u32,
    session_id: u32,
}

type FnNtQuerySystemInformation =
    unsafe extern "system" fn(u32, *mut c_void, u32, *mut u32) -> i32;

fn nt_query_sys_info() -> Option<FnNtQuerySystemInformation> {
    static PROC: OnceLock<Option<FnNtQuerySystemInformation>> = OnceLock::new();
    *PROC.get_or_init(|| unsafe {
        let dll = wide("ntdll.dll");
        let h = LoadLibraryW(dll.as_ptr());
        if h.is_null() {
            return None;
        }
        GetProcAddress(h, b"NtQuerySystemInformation\0".as_ptr()).map(|p| std::mem::transmute(p))
    })
}

#[derive(Clone, Debug)]
struct RawProc {
    pid: u32,
    ppid: u32,
    name: String,
    lower: String,
    private_bytes: u64,
    cpu_100ns: u64,
}

fn query_all_processes() -> Vec<RawProc> {
    let Some(nt_qsi) = nt_query_sys_info() else {
        return Vec::new();
    };
    const SYSTEM_PROCESS_INFORMATION: u32 = 5;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = -1073741820; // 0xC0000004

    unsafe {
        let mut buf_size: u32 = 512 * 1024;
        let mut buf: Vec<u8> = Vec::new();
        for _ in 0..5 {
            buf.resize(buf_size as usize, 0);
            let mut ret_len: u32 = 0;
            let st = nt_qsi(
                SYSTEM_PROCESS_INFORMATION,
                buf.as_mut_ptr().cast(),
                buf_size,
                &mut ret_len,
            );
            if st == 0 {
                break;
            }
            if st == STATUS_INFO_LENGTH_MISMATCH {
                buf_size = ret_len.max(buf_size.saturating_mul(2)).min(16 * 1024 * 1024);
                continue;
            }
            return Vec::new();
        }

        let mut out = Vec::with_capacity(280);
        let mut offset = 0usize;
        let min_sz = std::mem::size_of::<SystemProcessInformation>();
        while offset + min_sz <= buf.len() {
            let entry = &*(buf.as_ptr().add(offset) as *const SystemProcessInformation);
            let pid = entry.unique_process_id as u32;
            let ppid = entry.inherited_from_unique_process_id as u32;
            let name = if pid == 0 {
                "System Idle".to_string()
            } else if pid == 4 {
                "System".to_string()
            } else if !entry.image_name.buffer.is_null() && entry.image_name.length >= 2 {
                let chars = (entry.image_name.length as usize) / 2;
                let slice = std::slice::from_raw_parts(entry.image_name.buffer, chars);
                String::from_utf16_lossy(slice)
            } else {
                String::new()
            };
            if pid > 0 && !name.is_empty() {
                let lower = name.to_ascii_lowercase();
                let priv_b = entry.working_set_private_size.max(0) as u64;
                let cpu_t = (entry.kernel_time.max(0) as u64)
                    .saturating_add(entry.user_time.max(0) as u64);
                out.push(RawProc {
                    pid,
                    ppid,
                    name,
                    lower,
                    private_bytes: priv_b,
                    cpu_100ns: cpu_t,
                });
            }
            if entry.next_entry_offset == 0 {
                break;
            }
            let next = offset.saturating_add(entry.next_entry_offset as usize);
            if next <= offset || next >= buf.len() {
                break;
            }
            offset = next;
        }
        out
    }
}

fn logical_cpu_count() -> f64 {
    static CORES: OnceLock<f64> = OnceLock::new();
    *CORES.get_or_init(|| unsafe {
        let mut si: SYSTEM_INFO = std::mem::zeroed();
        GetSystemInfo(&mut si);
        (si.dwNumberOfProcessors.max(1)) as f64
    })
}

// ---------------------------------------------------------------- WASAPI Active Audio Session Protection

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
const IID_IAUDIO_SESSION_MANAGER2: GUID = GUID {
    data1: 0x77AA99A0,
    data2: 0x1BD6,
    data3: 0x484F,
    data4: [0x8B, 0xC7, 0x2C, 0x65, 0x4C, 0x9A, 0x9B, 0x6F],
};
const IID_IAUDIO_SESSION_CONTROL2: GUID = GUID {
    data1: 0xBFB7FF88,
    data2: 0x7239,
    data3: 0x4FC9,
    data4: [0x8F, 0xA2, 0x07, 0xC9, 0x50, 0xBE, 0x9C, 0x6D],
};

unsafe fn com_release(obj: *mut c_void) {
    if !obj.is_null() {
        let vtbl = *(obj as *const *const usize);
        let release: unsafe extern "system" fn(*mut c_void) -> u32 =
            std::mem::transmute(*vtbl.add(2));
        release(obj);
    }
}

/// Returns PIDs currently owning an **active** WASAPI audio playback (`eRender`) or mic (`eCapture`) session
/// so Spotify, YouTube, Discord, Zoom, or Teams never crackle or drop out.
pub fn active_audio_pids() -> HashSet<u32> {
    let mut pids = HashSet::new();
    unsafe {
        let hr_co = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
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

            // 0 = eRender (speakers/headphones), 1 = eCapture (mic/calls)
            for data_flow in [0i32, 1i32] {
                let mut dev: *mut c_void = null_mut();
                if get_default(enumerator, data_flow, 0 /* eConsole */, &mut dev) >= 0
                    && !dev.is_null()
                {
                    let dv = *(dev as *const *const usize);
                    let activate: unsafe extern "system" fn(
                        *mut c_void,
                        *const GUID,
                        u32,
                        *mut c_void,
                        *mut *mut c_void,
                    ) -> i32 = std::mem::transmute(*dv.add(3));
                    let mut mgr: *mut c_void = null_mut();
                    if activate(
                        dev,
                        &IID_IAUDIO_SESSION_MANAGER2,
                        CLSCTX_ALL,
                        null_mut(),
                        &mut mgr,
                    ) >= 0
                        && !mgr.is_null()
                    {
                        let mv = *(mgr as *const *const usize);
                        let get_enum: unsafe extern "system" fn(
                            *mut c_void,
                            *mut *mut c_void,
                        ) -> i32 = std::mem::transmute(*mv.add(5));
                        let mut sess_enum: *mut c_void = null_mut();
                        if get_enum(mgr, &mut sess_enum) >= 0 && !sess_enum.is_null() {
                            let sv = *(sess_enum as *const *const usize);
                            let get_count: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 =
                                std::mem::transmute(*sv.add(3));
                            let get_session: unsafe extern "system" fn(
                                *mut c_void,
                                i32,
                                *mut *mut c_void,
                            ) -> i32 = std::mem::transmute(*sv.add(4));
                            let mut count = 0i32;
                            if get_count(sess_enum, &mut count) >= 0 {
                                for i in 0..count.min(128) {
                                    let mut ctrl: *mut c_void = null_mut();
                                    if get_session(sess_enum, i, &mut ctrl) >= 0 && !ctrl.is_null()
                                    {
                                        let cv = *(ctrl as *const *const usize);
                                        let get_state: unsafe extern "system" fn(
                                            *mut c_void,
                                            *mut i32,
                                        ) -> i32 = std::mem::transmute(*cv.add(3));
                                        let mut state = 0i32;
                                        // AudioSessionStateActive == 1
                                        if get_state(ctrl, &mut state) >= 0 && state == 1 {
                                            let qi: unsafe extern "system" fn(
                                                *mut c_void,
                                                *const GUID,
                                                *mut *mut c_void,
                                            ) -> i32 = std::mem::transmute(*cv.add(0));
                                            let mut ctrl2: *mut c_void = null_mut();
                                            if qi(ctrl, &IID_IAUDIO_SESSION_CONTROL2, &mut ctrl2)
                                                >= 0
                                                && !ctrl2.is_null()
                                            {
                                                let c2v = *(ctrl2 as *const *const usize);
                                                let get_pid: unsafe extern "system" fn(
                                                    *mut c_void,
                                                    *mut u32,
                                                ) -> i32 = std::mem::transmute(*c2v.add(14));
                                                let mut pid = 0u32;
                                                if get_pid(ctrl2, &mut pid) >= 0 && pid > 4 {
                                                    pids.insert(pid);
                                                }
                                                com_release(ctrl2);
                                            }
                                        }
                                        com_release(ctrl);
                                    }
                                }
                            }
                            com_release(sess_enum);
                        }
                        com_release(mgr);
                    }
                    com_release(dev);
                }
            }
            com_release(enumerator);
        }
        if hr_co >= 0 {
            CoUninitialize();
        }
    }
    pids
}

// ---------------------------------------------------------------- Foreground & Safelist Protection

/// Critical Windows shell, audio, input, and security processes that must NEVER be throttled or trimmed.
fn is_critical_process(pid: u32, lower: &str) -> bool {
    if pid <= 4 {
        return true;
    }
    matches!(
        lower,
        "system"
            | "system idle"
            | "registry"
            | "memcompression"
            | "memory compression"
            | "smss.exe"
            | "csrss.exe"
            | "wininit.exe"
            | "winlogon.exe"
            | "services.exe"
            | "lsass.exe"
            | "svchost.exe"
            | "dwm.exe"
            | "explorer.exe"
            | "audiodg.exe"
            | "msmpeng.exe"
            | "mpdefendercoreservice.exe"
            | "nissrv.exe"
            | "securityhealthservice.exe"
            | "searchhost.exe"
            | "startmenuexperiencehost.exe"
            | "shellexperiencehost.exe"
            | "textinputhost.exe"
            | "runtimebroker.exe"
            | "ctfmon.exe"
            | "conhost.exe"
            | "openconsole.exe"
            | "applicationframehost.exe"
            | "fontdrvhost.exe"
            | "sihost.exe"
            | "taskhostw.exe"
            | "dllhost.exe"
            | "wudfhost.exe"
            | "dashost.exe"
            | "vmmemwsl"
            | "vmmem"
            | "lucent-rust.exe"
    )
}

/// Resolves the true owning PID of `hwnd`, unwrapping UWP `ApplicationFrameHost.exe` child `CoreWindow`s.
unsafe fn resolve_window_real_pid(hwnd: HWND) -> u32 {
    if hwnd.is_null() {
        return 0;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == 0 {
        return 0;
    }
    let mut cls = [0u16; 64];
    let len = GetClassNameW(hwnd, cls.as_mut_ptr(), cls.len() as i32);
    if len > 0 {
        let name = String::from_utf16_lossy(&cls[..len as usize]);
        if name == "ApplicationFrameWindow" {
            struct ChildCtx {
                host_pid: u32,
                real_pid: u32,
            }
            unsafe extern "system" fn cb(child: HWND, lparam: LPARAM) -> BOOL {
                let ctx = &mut *(lparam as *mut ChildCtx);
                let mut cpid = 0u32;
                GetWindowThreadProcessId(child, &mut cpid);
                if cpid != 0 && cpid != ctx.host_pid {
                    ctx.real_pid = cpid;
                    return 0;
                }
                1
            }
            let mut ctx = ChildCtx {
                host_pid: pid,
                real_pid: 0,
            };
            EnumChildWindows(hwnd, Some(cb), &mut ctx as *mut ChildCtx as LPARAM);
            if ctx.real_pid != 0 {
                return ctx.real_pid;
            }
        }
    }
    pid
}

/// Expands a set of seed PIDs (e.g. active foreground app or active audio app) to include their full
/// ancestor/descendant process tree and same-executable siblings (e.g. Chrome renderers or IDE helpers).
fn expand_protected_tree(procs: &[RawProc], seed_pids: &HashSet<u32>) -> (HashSet<u32>, HashSet<String>) {
    let mut protected_pids = seed_pids.clone();
    let mut protected_exes: HashSet<String> = HashSet::new();
    let by_pid: HashMap<u32, &RawProc> = procs.iter().map(|p| (p.pid, p)).collect();

    // Walk ancestors up to 4 hops (stopping before explorer.exe/services.exe/svchost.exe)
    for &spid in seed_pids {
        let mut cur = spid;
        for _ in 0..4 {
            let Some(p) = by_pid.get(&cur) else { break };
            if is_critical_process(p.pid, &p.lower) {
                break;
            }
            protected_pids.insert(p.pid);
            protected_exes.insert(p.lower.clone());
            if p.ppid <= 4 || p.ppid == cur {
                break;
            }
            cur = p.ppid;
        }
    }

    // Include same-exe siblings (e.g., all chrome.exe or Antigravity.exe workers)
    for p in procs {
        if protected_exes.contains(&p.lower) {
            protected_pids.insert(p.pid);
        }
    }

    // Walk descendants (3 passes covers browser -> gpu/utility, IDE -> node -> language_server)
    for _ in 0..3 {
        let mut added = false;
        for p in procs {
            if !protected_pids.contains(&p.pid) && protected_pids.contains(&p.ppid) {
                protected_pids.insert(p.pid);
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    (protected_pids, protected_exes)
}

fn friendly_app_name(raw_name: &str) -> String {
    let stem = raw_name
        .strip_suffix(".exe")
        .or_else(|| raw_name.strip_suffix(".EXE"))
        .unwrap_or(raw_name);
    match stem.to_ascii_lowercase().as_str() {
        "chrome" => "Google Chrome".to_string(),
        "msedge" => "Microsoft Edge".to_string(),
        "msedgewebview2" => "Edge WebView2".to_string(),
        "brave" => "Brave Browser".to_string(),
        "firefox" => "Firefox".to_string(),
        "antigravity" => "Antigravity".to_string(),
        "code" => "VS Code".to_string(),
        "msmpeng" => "Windows Defender".to_string(),
        "dwm" => "Desktop Window Mgr".to_string(),
        "explorer" => "File Explorer".to_string(),
        "memory compression" | "memcompression" => "Memory Compression".to_string(),
        "vmmemwsl" | "vmmem" => "WSL / VM Memory".to_string(),
        "windowsterminal" => "Windows Terminal".to_string(),
        "spotify" => "Spotify".to_string(),
        "discord" => "Discord".to_string(),
        "telegram" => "Telegram".to_string(),
        "whatsapp" => "WhatsApp".to_string(),
        "steam" | "steamwebhelper" => "Steam".to_string(),
        "node" => "Node.js".to_string(),
        "python" | "pythonw" => "Python".to_string(),
        "powershell" | "pwsh" => "PowerShell".to_string(),
        "searchhost" => "Windows Search".to_string(),
        "svchost" => "Windows Services".to_string(),
        "lenovovantage" | "lenovovantageservice" => "Lenovo Vantage".to_string(),
        _ => {
            let clean = stem
                .strip_suffix("_windows_x64")
                .or_else(|| stem.strip_suffix("-windows-x64"))
                .or_else(|| stem.strip_suffix("_x64"))
                .or_else(|| stem.strip_suffix("-x64"))
                .unwrap_or(stem);
            if clean.contains('_') || clean.contains('-') {
                clean
                    .split(|c| c == '_' || c == '-')
                    .filter(|w| !w.is_empty())
                    .map(|w| {
                        let mut cs = w.chars();
                        match cs.next() {
                            Some(f) => format!("{}{}", f.to_uppercase(), cs.as_str()),
                            None => String::new(),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            } else {
                let mut chars = clean.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                    None => raw_name.to_string(),
                }
            }
        }
    }
}

fn can_control_pid(pid: u32) -> bool {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION, 0, pid);
        if h.is_null() {
            false
        } else {
            CloseHandle(h);
            true
        }
    }
}

unsafe fn read_proc_creation_time(h: *mut c_void) -> Option<u64> {
    let mut ct: FILETIME = std::mem::zeroed();
    let mut et: FILETIME = std::mem::zeroed();
    let mut kt: FILETIME = std::mem::zeroed();
    let mut ut: FILETIME = std::mem::zeroed();
    if GetProcessTimes(h, &mut ct, &mut et, &mut kt, &mut ut) != 0 {
        Some(((ct.dwHighDateTime as u64) << 32) | (ct.dwLowDateTime as u64))
    } else {
        None
    }
}

// ---------------------------------------------------------------- Public Types & OptimizerEngine

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OptSortBy {
    Ram,
    Cpu,
}

#[derive(Clone, Debug)]
pub struct TopAppEntry {
    pub name: String,
    pub exe_lower: String,
    pub pids: Vec<u32>,
    pub proc_count: usize,
    pub private_mb: f32,
    pub cpu_pct: f32,
    pub is_system: bool,
    pub is_foreground: bool,
    pub is_audio: bool,
    pub is_eco: bool,
}

#[derive(Clone, Debug, Default)]
pub struct OptimizeOptions {
    pub eco_mode: bool,
    pub timer_throttle: bool,
    pub trim_ram: bool,
    pub clean_temp: bool,
}

#[derive(Clone, Debug, Default)]
pub struct OptimizeReport {
    pub eco_apps: usize,
    pub eco_procs: usize,
    pub trimmed_mb: f32,
    pub trim_cooldown_secs: u64,
    pub temp_mb: f32,
    pub temp_files: usize,
}

impl OptimizeReport {
    pub fn summary_line(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.eco_apps > 0 {
            parts.push(format!(
                "{} bg app{} -> Eco",
                self.eco_apps,
                if self.eco_apps == 1 { "" } else { "s" }
            ));
        }
        if self.trimmed_mb >= 1.0 {
            parts.push(format!("{:.0} MB idle RAM trimmed", self.trimmed_mb));
        } else if self.trim_cooldown_secs > 0 && parts.is_empty() {
            parts.push(format!("RAM trim cooldown ({}s)", self.trim_cooldown_secs));
        }
        if self.temp_files > 0 {
            parts.push(format!(
                "{:.1} MB temp ({} files)",
                self.temp_mb, self.temp_files
            ));
        }
        if parts.is_empty() {
            "System already optimized · active apps protected".to_string()
        } else {
            parts.join(" · ")
        }
    }
}

#[derive(Clone, Debug)]
struct SavedProcState {
    orig_ctrl: u32,
    orig_state: u32,
    orig_prio: u32,
    creation_time: u64,
    exe_lower: String,
}

pub struct OptimizerEngine {
    throttled: HashMap<u32, SavedProcState>,
    prev_cpu: HashMap<u32, u64>,
    prev_sample_at: Option<Instant>,
    last_trim_at: Option<Instant>,
    last_checked_fg: HWND,
}

const TRIM_COOLDOWN_SECS: u64 = 60;

impl OptimizerEngine {
    pub fn new() -> Self {
        Self {
            throttled: HashMap::new(),
            prev_cpu: HashMap::new(),
            prev_sample_at: None,
            last_trim_at: None,
            last_checked_fg: null_mut(),
        }
    }

    pub fn throttled_count(&self) -> usize {
        self.throttled.len()
    }

    pub fn throttled_app_count(&self) -> usize {
        let exes: HashSet<&str> = self.throttled.values().map(|s| s.exe_lower.as_str()).collect();
        exes.len()
    }

    pub fn trim_cooldown_remaining(&self) -> u64 {
        self.last_trim_at
            .map(|t| TRIM_COOLDOWN_SECS.saturating_sub(t.elapsed().as_secs()))
            .unwrap_or(0)
    }

    /// Clears temporary CPU delta map when popup closes (0 B idle overhead).
    pub fn clear_popup_samples(&mut self) {
        self.prev_cpu.clear();
        self.prev_cpu.shrink_to_fit();
        self.prev_sample_at = None;
    }

    /// Samples all system processes in a single syscall and returns grouped Top 5 resource consumers.
    pub fn sample_top_apps(
        &mut self,
        fg_hwnd: HWND,
        sort_by: OptSortBy,
        limit: usize,
    ) -> Vec<TopAppEntry> {
        let procs = query_all_processes();
        let now = Instant::now();
        let elapsed_100ns = self
            .prev_sample_at
            .map(|t| t.elapsed().as_secs_f64() * 10_000_000.0)
            .unwrap_or(0.0);
        let cores = logical_cpu_count();

        let fg_pid = unsafe { resolve_window_real_pid(fg_hwnd) };
        let mut fg_seeds = HashSet::new();
        if fg_pid > 4 {
            fg_seeds.insert(fg_pid);
        }
        let (fg_pids, _) = expand_protected_tree(&procs, &fg_seeds);
        let audio_seeds = active_audio_pids();
        let (audio_pids, _) = expand_protected_tree(&procs, &audio_seeds);
        let self_pid = unsafe { GetCurrentProcessId() };

        struct Acc {
            raw_name: String,
            pids: Vec<u32>,
            private_bytes: u64,
            cpu_pct: f64,
            any_fg: bool,
            any_audio: bool,
            any_eco: bool,
            all_critical: bool,
        }
        let mut groups: HashMap<String, Acc> = HashMap::with_capacity(96);
        let mut next_cpu: HashMap<u32, u64> = HashMap::with_capacity(procs.len());

        for p in &procs {
            next_cpu.insert(p.pid, p.cpu_100ns);
            let proc_cpu = if elapsed_100ns > 500_000.0 {
                if let Some(&prev) = self.prev_cpu.get(&p.pid) {
                    let delta = p.cpu_100ns.saturating_sub(prev) as f64;
                    ((delta / elapsed_100ns) * 100.0 / cores).clamp(0.0, 100.0)
                } else {
                    0.0
                }
            } else {
                0.0
            };

            let key = p.lower.clone();
            let entry = groups.entry(key).or_insert_with(|| Acc {
                raw_name: p.name.clone(),
                pids: Vec::new(),
                private_bytes: 0,
                cpu_pct: 0.0,
                any_fg: false,
                any_audio: false,
                any_eco: false,
                all_critical: true,
            });
            entry.pids.push(p.pid);
            entry.private_bytes = entry.private_bytes.saturating_add(p.private_bytes);
            entry.cpu_pct += proc_cpu;
            if fg_pids.contains(&p.pid) {
                entry.any_fg = true;
            }
            if audio_pids.contains(&p.pid) {
                entry.any_audio = true;
            }
            if self.throttled.contains_key(&p.pid) {
                entry.any_eco = true;
            }
            if p.pid != self_pid && !is_critical_process(p.pid, &p.lower) {
                entry.all_critical = false;
            }
        }

        self.prev_cpu = next_cpu;
        self.prev_sample_at = Some(now);

        let mut list: Vec<TopAppEntry> = groups
            .into_iter()
            .filter(|(_, a)| a.private_bytes >= 2 * 1024 * 1024 || a.cpu_pct >= 0.5)
            .map(|(exe_lower, a)| {
                let is_system = a.all_critical || !a.pids.iter().any(|&pid| can_control_pid(pid));
                TopAppEntry {
                    name: friendly_app_name(&a.raw_name),
                    exe_lower,
                    proc_count: a.pids.len(),
                    pids: a.pids,
                    private_mb: (a.private_bytes as f64 / (1024.0 * 1024.0)) as f32,
                    cpu_pct: a.cpu_pct.clamp(0.0, 100.0) as f32,
                    is_system,
                    is_foreground: a.any_fg,
                    is_audio: a.any_audio,
                    is_eco: a.any_eco,
                }
            })
            .collect();

        list.sort_by(|a, b| match sort_by {
            OptSortBy::Ram => b
                .private_mb
                .partial_cmp(&a.private_mb)
                .unwrap_or(std::cmp::Ordering::Equal),
            OptSortBy::Cpu => b
                .cpu_pct
                .partial_cmp(&a.cpu_pct)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    b.private_mb
                        .partial_cmp(&a.private_mb)
                        .unwrap_or(std::cmp::Ordering::Equal)
                }),
        });
        list.truncate(limit);
        list
    }

    /// Applies state-preserving EcoQoS to a single process, respecting self-managed processes.
    unsafe fn apply_eco_to_pid(
        &mut self,
        pid: u32,
        exe_lower: &str,
        timer_throttle: bool,
    ) -> bool {
        if self.throttled.contains_key(&pid) {
            return false;
        }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let orig_prio = GetPriorityClass(h);
        if orig_prio == 0
            || orig_prio == IDLE_PRIORITY_CLASS
            || orig_prio == ABOVE_NORMAL_PRIORITY_CLASS
            || orig_prio == HIGH_PRIORITY_CLASS
            || orig_prio == REALTIME_PRIORITY_CLASS
        {
            CloseHandle(h);
            return false;
        }
        let Some(creation_time) = read_proc_creation_time(h) else {
            CloseHandle(h);
            return false;
        };

        let mut cur_pt: PROCESS_POWER_THROTTLING_STATE = std::mem::zeroed();
        cur_pt.Version = PROCESS_POWER_THROTTLING_CURRENT_VERSION;
        let got_pt = GetProcessInformation(
            h,
            ProcessPowerThrottling,
            &mut cur_pt as *mut _ as *mut c_void,
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        ) != 0;
        let (orig_ctrl, orig_state) = if got_pt {
            (cur_pt.ControlMask, cur_pt.StateMask)
        } else {
            (0, 0)
        };

        // Already self-throttled into EcoQoS -> skip!
        if (orig_ctrl & PROCESS_POWER_THROTTLING_EXECUTION_SPEED) != 0
            && (orig_state & PROCESS_POWER_THROTTLING_EXECUTION_SPEED) != 0
        {
            CloseHandle(h);
            return false;
        }
        // Explicitly opted out of timer throttling (e.g. Chromium/Electron audio/GPU worker) -> never touch!
        let explicit_timer_opt_out =
            (orig_ctrl & PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION) != 0
                && (orig_state & PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION) == 0;
        if explicit_timer_opt_out {
            CloseHandle(h);
            return false;
        }

        let mut new_ctrl = orig_ctrl | PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
        let mut new_state = orig_state | PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
        if timer_throttle && (orig_ctrl & PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION) == 0 {
            new_ctrl |= PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION;
            new_state |= PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION;
        }

        let mut pt = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: new_ctrl,
            StateMask: new_state,
        };
        let mut ok = SetProcessInformation(
            h,
            ProcessPowerThrottling,
            &mut pt as *mut _ as *mut c_void,
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        ) != 0;
        if !ok && (new_ctrl & PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION) != 0 {
            // Fallback to EXECUTION_SPEED only if target rejects IGNORE_TIMER_RESOLUTION
            pt.ControlMask = orig_ctrl | PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
            pt.StateMask = orig_state | PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
            ok = SetProcessInformation(
                h,
                ProcessPowerThrottling,
                &mut pt as *mut _ as *mut c_void,
                std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
            ) != 0;
        }

        if ok {
            if orig_prio == NORMAL_PRIORITY_CLASS {
                let _ = SetPriorityClass(h, BELOW_NORMAL_PRIORITY_CLASS);
            }
            self.throttled.insert(
                pid,
                SavedProcState {
                    orig_ctrl,
                    orig_state,
                    orig_prio,
                    creation_time,
                    exe_lower: exe_lower.to_string(),
                },
            );
        }
        CloseHandle(h);
        ok
    }

    /// Restores a single previously-throttled PID back to its exact original `(ControlMask, StateMask, Priority)`.
    unsafe fn restore_pid_state(pid: u32, saved: &SavedProcState) {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION, 0, pid);
        if h.is_null() {
            return;
        }
        // Guard against PID reuse: only restore if creation_time matches exactly!
        if read_proc_creation_time(h) == Some(saved.creation_time) {
            let mut pt = PROCESS_POWER_THROTTLING_STATE {
                Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
                ControlMask: saved.orig_ctrl,
                StateMask: saved.orig_state,
            };
            let _ = SetProcessInformation(
                h,
                ProcessPowerThrottling,
                &mut pt as *mut _ as *mut c_void,
                std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
            );
            let _ = SetPriorityClass(h, saved.orig_prio);
        }
        CloseHandle(h);
    }

    /// Trims working set for a single PID (idle background apps only).
    unsafe fn trim_pid(pid: u32) -> bool {
        let h = OpenProcess(PROCESS_SET_QUOTA, 0, pid);
        if h.is_null() {
            return false;
        }
        let ok = SetProcessWorkingSetSize(h, usize::MAX, usize::MAX) != 0;
        CloseHandle(h);
        ok
    }

    /// Runs the user-confirmed optimization pass cleanly, protecting foreground, audio, and OS processes.
    pub fn optimize_all(&mut self, fg_hwnd: HWND, opts: &OptimizeOptions) -> OptimizeReport {
        let mut report = OptimizeReport::default();
        let procs = query_all_processes();
        let self_pid = unsafe { GetCurrentProcessId() };

        let fg_pid = unsafe { resolve_window_real_pid(fg_hwnd) };
        let mut protected_seeds = active_audio_pids();
        if fg_pid > 4 {
            protected_seeds.insert(fg_pid);
        }
        let (protected_pids, _) = expand_protected_tree(&procs, &protected_seeds);

        let before_ram = if opts.trim_ram {
            Some(read_mem_health())
        } else {
            None
        };

        let cooldown_rem = self.trim_cooldown_remaining();
        let do_trim = opts.trim_ram && cooldown_rem == 0;
        if opts.trim_ram && cooldown_rem > 0 {
            report.trim_cooldown_secs = cooldown_rem;
        }

        let mut eco_exes: HashSet<String> = HashSet::new();
        let mut any_trimmed = false;

        for p in &procs {
            if p.pid == self_pid
                || is_critical_process(p.pid, &p.lower)
                || protected_pids.contains(&p.pid)
            {
                continue;
            }
            if opts.eco_mode {
                if unsafe { self.apply_eco_to_pid(p.pid, &p.lower, opts.timer_throttle) } {
                    report.eco_procs += 1;
                    eco_exes.insert(p.lower.clone());
                }
            }
            if do_trim && p.private_bytes >= 24 * 1024 * 1024 {
                if unsafe { Self::trim_pid(p.pid) } {
                    any_trimmed = true;
                }
            }
        }
        report.eco_apps = eco_exes.len();

        if do_trim && any_trimmed {
            self.last_trim_at = Some(Instant::now());
            if let Some(before) = before_ram {
                let after = read_mem_health();
                let delta_gb = (before.phys_used_gb - after.phys_used_gb).max(0.0);
                report.trimmed_mb = delta_gb * 1024.0;
            }
        }

        if opts.clean_temp {
            let (files, bytes) = clean_old_temp_files();
            report.temp_files = files;
            report.temp_mb = (bytes as f64 / (1024.0 * 1024.0)) as f32;
        }

        report
    }

    /// Toggles Eco Mode for a single app group (all user-accessible PIDs in that group).
    pub fn toggle_app_eco(
        &mut self,
        exe_lower: &str,
        pids: &[u32],
        timer_throttle: bool,
    ) -> bool {
        let already_eco = pids.iter().any(|pid| self.throttled.contains_key(pid));
        if already_eco {
            for &pid in pids {
                if let Some(saved) = self.throttled.remove(&pid) {
                    unsafe { Self::restore_pid_state(pid, &saved) };
                }
            }
            false
        } else {
            let mut any = false;
            for &pid in pids {
                if unsafe { self.apply_eco_to_pid(pid, exe_lower, timer_throttle) } {
                    any = true;
                }
            }
            any
        }
    }

    /// Selectively trims working sets for one specific user app group (returns reclaimed MB).
    pub fn trim_app(&self, pids: &[u32]) -> f32 {
        let before = read_mem_health();
        let mut any = false;
        for &pid in pids {
            if unsafe { Self::trim_pid(pid) } {
                any = true;
            }
        }
        if any {
            let after = read_mem_health();
            ((before.phys_used_gb - after.phys_used_gb).max(0.0)) * 1024.0
        } else {
            0.0
        }
    }

    /// Gracefully requests top-level visible windows of `pids` to close via `SC_CLOSE` (never force-kills!).
    pub fn graceful_close_app(pids: &[u32]) -> usize {
        struct CloseCtx<'a> {
            pids: &'a [u32],
            closed: usize,
        }
        unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let ctx = &mut *(lparam as *mut CloseCtx);
            if IsWindowVisible(hwnd) != 0 {
                let mut wpid = 0u32;
                GetWindowThreadProcessId(hwnd, &mut wpid);
                if ctx.pids.contains(&wpid) {
                    let _ = PostMessageW(hwnd, WM_SYSCOMMAND, SC_CLOSE as usize, 0);
                    ctx.closed += 1;
                }
            }
            1
        }
        let mut ctx = CloseCtx { pids, closed: 0 };
        unsafe {
            EnumWindows(Some(cb), &mut ctx as *mut CloseCtx as LPARAM);
        }
        ctx.closed
    }

    /// Auto-restores any Eco-throttled processes belonging to the newly focused foreground app!
    /// Fast no-op (`O(1)`, zero syscalls) when `throttled` is empty OR foreground window hasn't changed.
    pub fn restore_if_focused(&mut self, fg_hwnd: HWND) -> usize {
        if self.throttled.is_empty() || fg_hwnd.is_null() || fg_hwnd == self.last_checked_fg {
            return 0;
        }
        self.last_checked_fg = fg_hwnd;
        let fg_pid = unsafe { resolve_window_real_pid(fg_hwnd) };
        if fg_pid <= 4 {
            return 0;
        }
        // Find matching exe_lower (either direct PID hit or by checking processes once if needed)
        let target_exe = self.throttled.get(&fg_pid).map(|s| s.exe_lower.clone());
        let to_restore: Vec<u32> = if let Some(ref exe) = target_exe {
            self.throttled
                .iter()
                .filter(|(&pid, s)| pid == fg_pid || s.exe_lower == *exe)
                .map(|(&pid, _)| pid)
                .collect()
        } else {
            // Check if fg_pid shares an exe with any throttled worker (e.g. browser main vs renderer)
            let procs = query_all_processes();
            if let Some(fg_proc) = procs.iter().find(|p| p.pid == fg_pid) {
                self.throttled
                    .iter()
                    .filter(|(_, s)| s.exe_lower == fg_proc.lower)
                    .map(|(&pid, _)| pid)
                    .collect()
            } else {
                Vec::new()
            }
        };
        let count = to_restore.len();
        for pid in to_restore {
            if let Some(saved) = self.throttled.remove(&pid) {
                unsafe { Self::restore_pid_state(pid, &saved) };
            }
        }
        if count > 0 {
            self.last_checked_fg = null_mut();
        }
        count
    }

    /// Restores ALL processes Eco-throttled by Lucent Rust back to their exact original OS state.
    pub fn restore_all(&mut self) -> usize {
        self.last_checked_fg = null_mut();
        let count = self.throttled.len();
        for (pid, saved) in self.throttled.drain() {
            unsafe { Self::restore_pid_state(pid, &saved) };
        }
        count
    }
}

/// Opt-in safe disk cleanup: removes ONLY unlocked files in `%TEMP%` older than 24 hours.
fn clean_old_temp_files() -> (usize, u64) {
    let Ok(dir) = std::env::var("TEMP").or_else(|_| std::env::var("TMP")) else {
        return (0, 0);
    };
    let cutoff = match SystemTime::now().checked_sub(Duration::from_secs(24 * 3600)) {
        Some(t) => t,
        None => return (0, 0),
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return (0, 0);
    };
    let mut files = 0usize;
    let mut bytes = 0u64;
    for entry in entries.flatten().take(400) {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let Ok(modified) = meta.modified() else { continue };
        if modified < cutoff {
            let sz = meta.len();
            if std::fs::remove_file(&path).is_ok() {
                files += 1;
                bytes = bytes.saturating_add(sz);
            }
        }
    }
    (files, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_mem_health_and_system_processes() {
        let m = read_mem_health();
        assert!(m.phys_total_gb > 1.0, "expected >1 GB physical RAM");
        assert!(m.commit_limit_gb > 1.0, "expected >1 GB commit limit");
        let procs = query_all_processes();
        assert!(procs.len() > 20, "expected >20 processes from NtQuerySystemInformation(5)");
        let (act, eff) = read_power_mode();
        let _ = (act.label(), eff.label());
    }
}
