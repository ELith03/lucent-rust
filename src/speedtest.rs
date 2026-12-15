//! Lightweight pure-Rust native Windows Internet Speed Test using `winhttp.dll`.
//! - Zero external crates, zero browser/WebView2, zero idle RAM/CPU (WinHTTP loads only on first click).
//! - Measures Idle Latency (ms), Download Speed (Mbps), Loaded Latency (ms), and Upload Speed (Mbps)
//!   against Cloudflare's public edge speed endpoints (`speed.cloudflare.com/__down` & `/__up`).
//! - RAII WinHTTP handles guarantee zero handle leaks even when cancelled mid-test.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SpeedPhase {
    Idle,
    Latency,
    Download,
    Upload,
    Done,
    Error,
}

#[derive(Clone, Debug)]
pub struct SpeedTestSnapshot {
    pub phase: SpeedPhase,
    pub progress: f32, // 0.0..=1.0
    pub hero_mbps: f64,
    pub download_mbps: Option<f64>,
    pub upload_mbps: Option<f64>,
    pub idle_ms: Option<f64>,
    pub loaded_ms: Option<f64>,
    pub error_msg: String,
}

impl Default for SpeedTestSnapshot {
    fn default() -> Self {
        Self {
            phase: SpeedPhase::Idle,
            progress: 0.0,
            hero_mbps: 0.0,
            download_mbps: None,
            upload_mbps: None,
            idle_ms: None,
            loaded_ms: None,
            error_msg: String::new(),
        }
    }
}

/// Handle to an active or completed background speed test run.
pub struct SpeedTestHandle {
    pub cancel: Arc<AtomicBool>,
    pub state: Arc<Mutex<SpeedTestSnapshot>>,
}

impl SpeedTestHandle {
    pub fn snapshot(&self) -> SpeedTestSnapshot {
        self.state
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------- Native WinHTTP Dynamic Loader (On-Demand)

type HInternet = *mut c_void;

type FnWinHttpOpen = extern "system" fn(*const u16, u32, *const u16, *const u16, u32) -> HInternet;
type FnWinHttpSetTimeouts = extern "system" fn(HInternet, i32, i32, i32, i32) -> i32;
type FnWinHttpConnect = extern "system" fn(HInternet, *const u16, u16, u32) -> HInternet;
type FnWinHttpOpenRequest = extern "system" fn(
    HInternet,
    *const u16,
    *const u16,
    *const u16,
    *const u16,
    *const *const u16,
    u32,
) -> HInternet;
type FnWinHttpSendRequest =
    extern "system" fn(HInternet, *const u16, u32, *const c_void, u32, u32, usize) -> i32;
type FnWinHttpWriteData = extern "system" fn(HInternet, *const c_void, u32, *mut u32) -> i32;
type FnWinHttpReceiveResponse = extern "system" fn(HInternet, *mut c_void) -> i32;
type FnWinHttpQueryHeaders =
    extern "system" fn(HInternet, u32, *const u16, *mut c_void, *mut u32, *mut u32) -> i32;
type FnWinHttpReadData = extern "system" fn(HInternet, *mut c_void, u32, *mut u32) -> i32;
type FnWinHttpCloseHandle = extern "system" fn(HInternet) -> i32;

struct WinHttpProcs {
    open: FnWinHttpOpen,
    set_timeouts: FnWinHttpSetTimeouts,
    connect: FnWinHttpConnect,
    open_request: FnWinHttpOpenRequest,
    send_request: FnWinHttpSendRequest,
    write_data: FnWinHttpWriteData,
    receive_response: FnWinHttpReceiveResponse,
    query_headers: FnWinHttpQueryHeaders,
    read_data: FnWinHttpReadData,
    close_handle: FnWinHttpCloseHandle,
}

const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
const INTERNET_DEFAULT_HTTPS_PORT: u16 = 443;

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn winhttp_procs() -> Option<&'static WinHttpProcs> {
    static CACHE: OnceLock<Option<WinHttpProcs>> = OnceLock::new();
    CACHE
        .get_or_init(|| unsafe {
            let dll = wide_z("winhttp.dll");
            let hmod = LoadLibraryW(dll.as_ptr());
            if hmod.is_null() {
                return None;
            }
            Some(WinHttpProcs {
                open: std::mem::transmute(GetProcAddress(hmod, b"WinHttpOpen\0".as_ptr())?),
                set_timeouts: std::mem::transmute(GetProcAddress(
                    hmod,
                    b"WinHttpSetTimeouts\0".as_ptr(),
                )?),
                connect: std::mem::transmute(GetProcAddress(hmod, b"WinHttpConnect\0".as_ptr())?),
                open_request: std::mem::transmute(GetProcAddress(
                    hmod,
                    b"WinHttpOpenRequest\0".as_ptr(),
                )?),
                send_request: std::mem::transmute(GetProcAddress(
                    hmod,
                    b"WinHttpSendRequest\0".as_ptr(),
                )?),
                write_data: std::mem::transmute(GetProcAddress(
                    hmod,
                    b"WinHttpWriteData\0".as_ptr(),
                )?),
                receive_response: std::mem::transmute(GetProcAddress(
                    hmod,
                    b"WinHttpReceiveResponse\0".as_ptr(),
                )?),
                query_headers: std::mem::transmute(GetProcAddress(
                    hmod,
                    b"WinHttpQueryHeaders\0".as_ptr(),
                )?),
                read_data: std::mem::transmute(GetProcAddress(
                    hmod,
                    b"WinHttpReadData\0".as_ptr(),
                )?),
                close_handle: std::mem::transmute(GetProcAddress(
                    hmod,
                    b"WinHttpCloseHandle\0".as_ptr(),
                )?),
            })
        })
        .as_ref()
}

struct HandleGuard {
    h: HInternet,
    close: FnWinHttpCloseHandle,
}

// WinHTTP session HINTERNET handles are documented thread-safe for concurrent WinHttpConnect calls.
unsafe impl Send for HandleGuard {}
unsafe impl Sync for HandleGuard {}

impl HandleGuard {
    fn new(h: HInternet, close: FnWinHttpCloseHandle) -> Option<Self> {
        if h.is_null() {
            None
        } else {
            Some(Self { h, close })
        }
    }
}

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.h.is_null() {
            (self.close)(self.h);
        }
    }
}

fn is_http_2xx(wh: &WinHttpProcs, req: &HandleGuard) -> bool {
    let mut status: u32 = 0;
    let mut sz = std::mem::size_of::<u32>() as u32;
    (wh.query_headers)(
        req.h,
        WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
        null(),
        &mut status as *mut u32 as *mut c_void,
        &mut sz,
        null_mut(),
    ) != 0
        && (200..300).contains(&status)
}

fn drain_response_eof(wh: &WinHttpProcs, req: &HandleGuard) {
    let mut tmp = [0u8; 512];
    let mut total = 0usize;
    while total < 65_536 {
        let mut got: u32 = 0;
        if (wh.read_data)(
            req.h,
            tmp.as_mut_ptr() as *mut c_void,
            tmp.len() as u32,
            &mut got,
        ) == 0
            || got == 0
        {
            break;
        }
        total += got as usize;
    }
}

fn open_session(wh: &WinHttpProcs) -> Option<HandleGuard> {
    let ua = wide_z("LucentRust/1.0");
    let mut h = (wh.open)(ua.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0);
    if h.is_null() {
        h = (wh.open)(ua.as_ptr(), WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, null(), null(), 0);
    }
    let guard = HandleGuard::new(h, wh.close_handle)?;
    let _ = (wh.set_timeouts)(guard.h, 4000, 4000, 6000, 6000);
    Some(guard)
}

fn open_connect(wh: &WinHttpProcs, sess: &HandleGuard) -> Option<HandleGuard> {
    let host = wide_z("speed.cloudflare.com");
    let h = (wh.connect)(sess.h, host.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0);
    HandleGuard::new(h, wh.close_handle)
}

/// Sends a single lightweight 0-byte HTTPS ping over an already-connected TLS session and returns RTT in ms.
fn ping_once(wh: &WinHttpProcs, conn: &HandleGuard, seq: u32) -> Option<f64> {
    let verb = wide_z("GET");
    let path = wide_z(&format!("/__down?bytes=0&r={seq}"));
    let req_h = (wh.open_request)(
        conn.h,
        verb.as_ptr(),
        path.as_ptr(),
        null(),
        null(),
        null(),
        WINHTTP_FLAG_SECURE,
    );
    let req = HandleGuard::new(req_h, wh.close_handle)?;
    let t0 = Instant::now();
    if (wh.send_request)(req.h, null(), 0, null(), 0, 0, 0) == 0 {
        return None;
    }
    if (wh.receive_response)(req.h, null_mut()) == 0 {
        return None;
    }
    if !is_http_2xx(wh, &req) {
        return None;
    }
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    // Drain response to EOF cleanly so keep-alive connection stays reusable
    drain_response_eof(wh, &req);
    Some(elapsed_ms)
}

fn median(samples: &mut [f64]) -> Option<f64> {
    if samples.is_empty() {
        return None;
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mid = samples.len() / 2;
    if samples.len() % 2 == 1 {
        Some(samples[mid])
    } else {
        Some((samples[mid - 1] + samples[mid]) * 0.5)
    }
}

fn notify(hwnd_raw: isize, msg: u32, gen: usize) {
    if hwnd_raw != 0 {
        unsafe {
            PostMessageW(hwnd_raw as HWND, msg, gen, 0);
        }
    }
}

fn publish(
    state: &Arc<Mutex<SpeedTestSnapshot>>,
    hwnd_raw: isize,
    msg: u32,
    gen: usize,
    f: impl FnOnce(&mut SpeedTestSnapshot),
) {
    if let Ok(mut g) = state.lock() {
        f(&mut g);
    }
    notify(hwnd_raw, msg, gen);
}

/// Starts a live asynchronous speed test on background threads and posts `notify_msg(gen, 0)` on progress.
pub fn start_speed_test(notify_hwnd: HWND, notify_msg: u32, gen: usize) -> SpeedTestHandle {
    let cancel = Arc::new(AtomicBool::new(false));
    let state = Arc::new(Mutex::new(SpeedTestSnapshot {
        phase: SpeedPhase::Latency,
        progress: 0.03,
        ..SpeedTestSnapshot::default()
    }));

    let c_clone = Arc::clone(&cancel);
    let s_clone = Arc::clone(&state);
    let hwnd_raw = notify_hwnd as isize;

    if std::thread::Builder::new()
        .name("lucent-speed".into())
        .spawn(move || {
            run_speed_test(c_clone, s_clone, hwnd_raw, notify_msg, gen);
        })
        .is_err()
    {
        publish(&state, hwnd_raw, notify_msg, gen, |s| {
            s.phase = SpeedPhase::Error;
            s.error_msg = "Failed to start speed test thread".to_string();
        });
    }

    SpeedTestHandle { cancel, state }
}

fn run_speed_test(
    cancel: Arc<AtomicBool>,
    state: Arc<Mutex<SpeedTestSnapshot>>,
    hwnd_raw: isize,
    notify_msg: u32,
    gen: usize,
) {
    let Some(wh) = winhttp_procs() else {
        publish(&state, hwnd_raw, notify_msg, gen, |s| {
            s.phase = SpeedPhase::Error;
            s.error_msg = "WinHTTP unavailable".to_string();
        });
        return;
    };

    let Some(sess) = open_session(wh).map(Arc::new) else {
        publish(&state, hwnd_raw, notify_msg, gen, |s| {
            s.phase = SpeedPhase::Error;
            s.error_msg = "Could not open network session".to_string();
        });
        return;
    };
    let Some(ping_conn) = open_connect(wh, &sess) else {
        publish(&state, hwnd_raw, notify_msg, gen, |s| {
            s.phase = SpeedPhase::Error;
            s.error_msg = "Could not reach speed server".to_string();
        });
        return;
    };

    // -------------------------------------------------------- Phase 1: Warm-up + Idle Latency (ms)
    if ping_once(wh, &ping_conn, 0).is_none() {
        if !cancel.load(Ordering::Relaxed) {
            publish(&state, hwnd_raw, notify_msg, gen, |s| {
                s.phase = SpeedPhase::Error;
                s.error_msg = "No internet or server blocked".to_string();
            });
        }
        return;
    }

    let mut idle_samples = Vec::with_capacity(6);
    for i in 1..=6 {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        if let Some(ms) = ping_once(wh, &ping_conn, i) {
            idle_samples.push(ms);
            let mut copy = idle_samples.clone();
            let cur_med = median(&mut copy);
            publish(&state, hwnd_raw, notify_msg, gen, |s| {
                s.phase = SpeedPhase::Latency;
                s.idle_ms = cur_med;
                s.progress = 0.04 + (i as f32 / 6.0) * 0.11;
            });
        }
        std::thread::sleep(Duration::from_millis(35));
    }

    let idle_final = median(&mut idle_samples);
    if cancel.load(Ordering::Relaxed) {
        return;
    }

    // -------------------------------------------------------- Phase 2: Download (Mbps) + Loaded Latency (ms)
    let dl_stop = Arc::new(AtomicBool::new(false));
    let dl_bytes = Arc::new(AtomicU64::new(0));
    let loaded_samples = Arc::new(Mutex::new(Vec::<f64>::new()));

    publish(&state, hwnd_raw, notify_msg, gen, |s| {
        s.phase = SpeedPhase::Download;
        s.idle_ms = idle_final;
        s.progress = 0.16;
    });

    // Spawn 4 parallel HTTPS download workers streaming 10 MB chunks (reusing 1 shared WinHTTP session!)
    let mut dl_workers = Vec::new();
    for worker_id in 0..4u32 {
        let stop_w = Arc::clone(&dl_stop);
        let cancel_w = Arc::clone(&cancel);
        let bytes_w = Arc::clone(&dl_bytes);
        let sess_w = Arc::clone(&sess);
        if let Ok(jh) = std::thread::Builder::new()
            .name(format!("lucent-dl-{worker_id}"))
            .spawn(move || {
                let Some(wh) = winhttp_procs() else { return };
                let Some(conn) = open_connect(wh, &sess_w) else { return };
                let verb = wide_z("GET");
                let mut buf = vec![0u8; 65536];
                let mut seq = 0u32;
                while !stop_w.load(Ordering::Relaxed) && !cancel_w.load(Ordering::Relaxed) {
                    seq += 1;
                    let path = wide_z(&format!("/__down?bytes=10000000&w={worker_id}&s={seq}"));
                    let req_h = (wh.open_request)(
                        conn.h,
                        verb.as_ptr(),
                        path.as_ptr(),
                        null(),
                        null(),
                        null(),
                        WINHTTP_FLAG_SECURE,
                    );
                    let Some(req) = HandleGuard::new(req_h, wh.close_handle) else {
                        break;
                    };
                    if (wh.send_request)(req.h, null(), 0, null(), 0, 0, 0) == 0 {
                        break;
                    }
                    if (wh.receive_response)(req.h, null_mut()) == 0 {
                        break;
                    }
                    if !is_http_2xx(wh, &req) {
                        break;
                    }
                    loop {
                        if stop_w.load(Ordering::Relaxed) || cancel_w.load(Ordering::Relaxed) {
                            break;
                        }
                        let mut read_n: u32 = 0;
                        let ok = (wh.read_data)(
                            req.h,
                            buf.as_mut_ptr() as *mut c_void,
                            buf.len() as u32,
                            &mut read_n,
                        );
                        if ok == 0 || read_n == 0 {
                            break;
                        }
                        bytes_w.fetch_add(read_n as u64, Ordering::Relaxed);
                    }
                }
            })
        {
            dl_workers.push(jh);
        }
    }

    // Reuse the warmed ping_conn for Loaded Latency under download load (0 extra TLS handshake!)
    let loaded_worker = {
        let stop_p = Arc::clone(&dl_stop);
        let cancel_p = Arc::clone(&cancel);
        let samples_p = Arc::clone(&loaded_samples);
        std::thread::Builder::new()
            .name("lucent-lping".into())
            .spawn(move || {
                let Some(wh) = winhttp_procs() else { return };
                let mut seq = 901u32;
                while !stop_p.load(Ordering::Relaxed) && !cancel_p.load(Ordering::Relaxed) {
                    if let Some(ms) = ping_once(wh, &ping_conn, seq) {
                        if let Ok(mut g) = samples_p.lock() {
                            g.push(ms);
                        }
                    }
                    seq += 1;
                    for _ in 0..7 {
                        if stop_p.load(Ordering::Relaxed) || cancel_p.load(Ordering::Relaxed) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(45));
                    }
                }
            })
            .ok()
    };

    let dl_duration = Duration::from_millis(5200);
    let dl_start = Instant::now();
    let mut dl_measure_start: Option<(Instant, u64)> = None;
    let mut smooth_dl = 0.0f64;

    while dl_start.elapsed() < dl_duration {
        if cancel.load(Ordering::Relaxed) {
            dl_stop.store(true, Ordering::Relaxed);
            for w in dl_workers {
                let _ = w.join();
            }
            if let Some(lp) = loaded_worker {
                let _ = lp.join();
            }
            return;
        }
        std::thread::sleep(Duration::from_millis(120));
        let now = Instant::now();
        let total_b = dl_bytes.load(Ordering::Relaxed);
        let elapsed = dl_start.elapsed().as_secs_f64();

        // Skip initial 450ms TCP slow-start for accurate sustained measurement
        if dl_measure_start.is_none() && elapsed >= 0.45 && total_b > 0 {
            dl_measure_start = Some((now, total_b));
        }

        let live_mbps = if let Some((t0, b0)) = dl_measure_start {
            let dt = now.duration_since(t0).as_secs_f64();
            if dt >= 0.15 {
                ((total_b.saturating_sub(b0)) as f64 * 8.0) / (dt * 1_000_000.0)
            } else {
                (total_b as f64 * 8.0) / (elapsed.max(0.05) * 1_000_000.0)
            }
        } else {
            (total_b as f64 * 8.0) / (elapsed.max(0.05) * 1_000_000.0)
        };

        smooth_dl = if smooth_dl < 0.01 {
            live_mbps
        } else {
            smooth_dl * 0.65 + live_mbps * 0.35
        };

        let cur_loaded = loaded_samples
            .lock()
            .ok()
            .and_then(|g| {
                let mut v = g.clone();
                median(&mut v)
            });

        let frac = (elapsed / dl_duration.as_secs_f64()).clamp(0.0, 1.0) as f32;
        publish(&state, hwnd_raw, notify_msg, gen, |s| {
            s.phase = SpeedPhase::Download;
            s.hero_mbps = smooth_dl;
            s.download_mbps = if total_b > 0 { Some(smooth_dl) } else { None };
            s.loaded_ms = cur_loaded;
            s.progress = 0.16 + frac * 0.49;
        });
    }

    dl_stop.store(true, Ordering::Relaxed);
    let final_dl_bytes = dl_bytes.load(Ordering::Relaxed);
    let dl_final_mbps = if let Some((t0, b0)) = dl_measure_start {
        let dt = t0.elapsed().as_secs_f64().max(0.2);
        ((final_dl_bytes.saturating_sub(b0)) as f64 * 8.0) / (dt * 1_000_000.0)
    } else if final_dl_bytes > 0 {
        (final_dl_bytes as f64 * 8.0) / (dl_start.elapsed().as_secs_f64().max(0.2) * 1_000_000.0)
    } else {
        0.0
    };

    for w in dl_workers {
        let _ = w.join();
    }
    if let Some(lp) = loaded_worker {
        let _ = lp.join();
    }

    let loaded_final = loaded_samples
        .lock()
        .ok()
        .and_then(|g| {
            let mut v = g.clone();
            median(&mut v)
        })
        .or(idle_final);

    if cancel.load(Ordering::Relaxed) {
        return;
    }

    if final_dl_bytes == 0 {
        publish(&state, hwnd_raw, notify_msg, gen, |s| {
            s.phase = SpeedPhase::Error;
            s.error_msg = "Download failed or blocked by network".to_string();
        });
        return;
    }

    // -------------------------------------------------------- Phase 3: Upload Speed (Mbps)
    let ul_stop = Arc::new(AtomicBool::new(false));
    let ul_acked_bytes = Arc::new(AtomicU64::new(0));

    publish(&state, hwnd_raw, notify_msg, gen, |s| {
        s.phase = SpeedPhase::Upload;
        s.download_mbps = Some(dl_final_mbps);
        s.loaded_ms = loaded_final;
        s.progress = 0.66;
    });

    // Spawn 3 parallel HTTPS upload workers using adaptive server-acknowledged POST payloads
    // Starts at 64 KB so slower links get accurate acks, scaling up to 1 MB on fast links!
    let mut ul_workers = Vec::new();
    for worker_id in 0..3u32 {
        let stop_w = Arc::clone(&ul_stop);
        let cancel_w = Arc::clone(&cancel);
        let bytes_w = Arc::clone(&ul_acked_bytes);
        let sess_w = Arc::clone(&sess);
        if let Ok(jh) = std::thread::Builder::new()
            .name(format!("lucent-ul-{worker_id}"))
            .spawn(move || {
                let Some(wh) = winhttp_procs() else { return };
                let Some(conn) = open_connect(wh, &sess_w) else { return };
                let verb = wide_z("POST");
                let path = wide_z("/__up");
                let hdrs = wide_z("Content-Type: application/octet-stream\r\n");
                let chunk = vec![0x5Au8; 32_768];
                let mut payload_bytes: u32 = 65_536; // 64 KB -> scales up to 1 MB on fast links

                while !stop_w.load(Ordering::Relaxed) && !cancel_w.load(Ordering::Relaxed) {
                    let req_h = (wh.open_request)(
                        conn.h,
                        verb.as_ptr(),
                        path.as_ptr(),
                        null(),
                        null(),
                        null(),
                        WINHTTP_FLAG_SECURE,
                    );
                    let Some(req) = HandleGuard::new(req_h, wh.close_handle) else {
                        break;
                    };
                    let t_req = Instant::now();
                    if (wh.send_request)(
                        req.h,
                        hdrs.as_ptr(),
                        u32::MAX,
                        null(),
                        0,
                        payload_bytes,
                        0,
                    ) == 0
                    {
                        break;
                    }
                    let mut remaining = payload_bytes;
                    let mut aborted = false;
                    while remaining > 0 {
                        if stop_w.load(Ordering::Relaxed) || cancel_w.load(Ordering::Relaxed) {
                            aborted = true;
                            break;
                        }
                        let to_write = remaining.min(chunk.len() as u32);
                        let mut written: u32 = 0;
                        if (wh.write_data)(
                            req.h,
                            chunk.as_ptr() as *const c_void,
                            to_write,
                            &mut written,
                        ) == 0
                            || written == 0
                        {
                            aborted = true;
                            break;
                        }
                        remaining = remaining.saturating_sub(written);
                    }
                    if aborted {
                        break;
                    }
                    if (wh.receive_response)(req.h, null_mut()) == 0 {
                        break;
                    }
                    if !is_http_2xx(wh, &req) {
                        break;
                    }
                    // Drain response to EOF so HTTP/1.1 keep-alive connection stays pooled
                    drain_response_eof(wh, &req);
                    bytes_w.fetch_add(payload_bytes as u64, Ordering::Relaxed);
                    let req_ms = t_req.elapsed().as_millis();
                    if req_ms < 220 && payload_bytes < 1_048_576 {
                        payload_bytes = (payload_bytes * 2).min(1_048_576);
                    }
                }
            })
        {
            ul_workers.push(jh);
        }
    }

    let ul_duration = Duration::from_millis(4500);
    let ul_start = Instant::now();
    let mut ul_measure_start: Option<(Instant, u64)> = None;
    let mut smooth_ul = 0.0f64;

    while ul_start.elapsed() < ul_duration {
        if cancel.load(Ordering::Relaxed) {
            ul_stop.store(true, Ordering::Relaxed);
            for w in ul_workers {
                let _ = w.join();
            }
            return;
        }
        std::thread::sleep(Duration::from_millis(140));
        let now = Instant::now();
        let total_b = ul_acked_bytes.load(Ordering::Relaxed);
        let elapsed = ul_start.elapsed().as_secs_f64();

        // Skip initial 350ms TLS/TCP slow-start once first upload ack arrives
        if ul_measure_start.is_none() && elapsed >= 0.35 && total_b > 0 {
            ul_measure_start = Some((now, total_b));
        }

        if total_b > 0 {
            let live_ul = if let Some((t0, b0)) = ul_measure_start {
                let dt = now.duration_since(t0).as_secs_f64();
                if dt >= 0.2 && total_b > b0 {
                    ((total_b.saturating_sub(b0)) as f64 * 8.0) / (dt * 1_000_000.0)
                } else {
                    (total_b as f64 * 8.0) / (elapsed.max(0.1) * 1_000_000.0)
                }
            } else {
                (total_b as f64 * 8.0) / (elapsed.max(0.1) * 1_000_000.0)
            };
            smooth_ul = if smooth_ul < 0.01 {
                live_ul
            } else {
                smooth_ul * 0.65 + live_ul * 0.35
            };
        }
        let frac = (elapsed / ul_duration.as_secs_f64()).clamp(0.0, 1.0) as f32;
        publish(&state, hwnd_raw, notify_msg, gen, |s| {
            s.phase = SpeedPhase::Upload;
            if total_b > 0 {
                s.hero_mbps = smooth_ul;
                s.upload_mbps = Some(smooth_ul);
            }
            s.progress = 0.66 + frac * 0.32;
        });
    }

    ul_stop.store(true, Ordering::Relaxed);
    let final_ul_bytes = ul_acked_bytes.load(Ordering::Relaxed);
    let ul_final_mbps = if let Some((t0, b0)) = ul_measure_start {
        let dt = t0.elapsed().as_secs_f64();
        if dt >= 0.3 && final_ul_bytes > b0 {
            ((final_ul_bytes.saturating_sub(b0)) as f64 * 8.0) / (dt * 1_000_000.0)
        } else {
            (final_ul_bytes as f64 * 8.0) / (ul_start.elapsed().as_secs_f64().max(0.2) * 1_000_000.0)
        }
    } else {
        (final_ul_bytes as f64 * 8.0) / (ul_start.elapsed().as_secs_f64().max(0.2) * 1_000_000.0)
    };

    for w in ul_workers {
        let _ = w.join();
    }

    if cancel.load(Ordering::Relaxed) {
        return;
    }

    // -------------------------------------------------------- Complete!
    // Show Download Speed as the big headline number (like Fast.com), with all 4 stats cleanly populated below!
    publish(&state, hwnd_raw, notify_msg, gen, |s| {
        s.phase = SpeedPhase::Done;
        s.hero_mbps = dl_final_mbps;
        s.download_mbps = Some(dl_final_mbps);
        s.upload_mbps = Some(ul_final_mbps);
        s.idle_ms = idle_final;
        s.loaded_ms = loaded_final;
        s.progress = 1.0;
    });
}
