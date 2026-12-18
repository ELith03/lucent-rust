//! On-demand pure-Rust GitHub Releases self-updater for Lucent Rust.
//! Zero background network polling — only runs when the user clicks "Check for Updates..."
//! in the Dock Menu. Uses WinHTTP + Windows CNG (`bcrypt.dll`) SHA-256 verification.

use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::{CloseHandle, HWND, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, PostMessageW, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_TOPMOST,
    MB_YESNO, SW_SHOWNORMAL, WM_CLOSE,
};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub(crate) mod progress;

static UPDATE_RUNNING: AtomicBool = AtomicBool::new(false);

struct UpdateGuard;

impl Drop for UpdateGuard {
    fn drop(&mut self) {
        UPDATE_RUNNING.store(false, Ordering::Release);
    }
}

#[link(name = "winhttp")]
extern "system" {
    fn WinHttpOpen(
        pszAgentW: *const u16,
        dwAccessType: u32,
        pszProxyW: *const u16,
        pszProxyBypassW: *const u16,
        dwFlags: u32,
    ) -> *mut c_void;
    fn WinHttpConnect(
        hSession: *mut c_void,
        pswzServerName: *const u16,
        nServerPort: u16,
        dwReserved: u32,
    ) -> *mut c_void;
    fn WinHttpOpenRequest(
        hConnect: *mut c_void,
        pwszVerb: *const u16,
        pwszObjectName: *const u16,
        pwszVersion: *const u16,
        pwszReferrer: *const u16,
        ppwszAcceptTypes: *const *const u16,
        dwFlags: u32,
    ) -> *mut c_void;
    fn WinHttpAddRequestHeaders(
        hRequest: *mut c_void,
        lpszHeaders: *const u16,
        dwHeadersLength: u32,
        dwModifiers: u32,
    ) -> i32;
    fn WinHttpSendRequest(
        hRequest: *mut c_void,
        lpszHeaders: *const u16,
        dwHeadersLength: u32,
        lpOptional: *const c_void,
        dwOptionalLength: u32,
        dwTotalLength: u32,
        dwContext: usize,
    ) -> i32;
    fn WinHttpReceiveResponse(hRequest: *mut c_void, lpReserved: *mut c_void) -> i32;
    fn WinHttpQueryHeaders(
        hRequest: *mut c_void,
        dwInfoLevel: u32,
        pwszName: *const u16,
        lpBuffer: *mut c_void,
        lpdwBufferLength: *mut u32,
        lpdwIndex: *mut u32,
    ) -> i32;
    fn WinHttpReadData(
        hRequest: *mut c_void,
        lpBuffer: *mut c_void,
        dwNumberOfBytesToRead: u32,
        lpdwNumberOfBytesRead: *mut u32,
    ) -> i32;
    fn WinHttpSetTimeouts(
        hInternet: *mut c_void,
        nResolveTimeout: i32,
        nConnectTimeout: i32,
        nSendTimeout: i32,
        nReceiveTimeout: i32,
    ) -> i32;
    fn WinHttpCloseHandle(hInternet: *mut c_void) -> i32;
}

#[link(name = "bcrypt")]
extern "system" {
    fn BCryptOpenAlgorithmProvider(
        phAlgorithm: *mut *mut c_void,
        pszAlgId: *const u16,
        pszImplementation: *const u16,
        dwFlags: u32,
    ) -> i32;
    fn BCryptCloseAlgorithmProvider(hAlgorithm: *mut c_void, dwFlags: u32) -> i32;
    fn BCryptCreateHash(
        hAlgorithm: *mut c_void,
        phHash: *mut *mut c_void,
        pbHashObject: *mut u8,
        cbHashObject: u32,
        pbSecret: *mut u8,
        cbSecret: u32,
        dwFlags: u32,
    ) -> i32;
    fn BCryptHashData(
        hHash: *mut c_void,
        pbInput: *const u8,
        cbInput: u32,
        dwFlags: u32,
    ) -> i32;
    fn BCryptFinishHash(
        hHash: *mut c_void,
        pbOutput: *mut u8,
        cbOutput: u32,
        dwFlags: u32,
    ) -> i32;
    fn BCryptDestroyHash(hHash: *mut c_void) -> i32;
}

const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const WINHTTP_ADDREQ_FLAG_ADD: u32 = 0x2000_0000;
const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn parse_https_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("https://")?;
    let (host, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if host.is_empty() {
        None
    } else {
        Some((host, path))
    }
}

fn https_get_bytes(url: &str, accept: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    https_get_with_progress(url, accept, max_bytes, |_| {})
}

fn https_get_with_progress(
    url: &str,
    accept: &str,
    max_bytes: usize,
    mut on_progress: impl FnMut(usize),
) -> Result<Vec<u8>, String> {
    let (host, path) = parse_https_url(url).ok_or_else(|| "Invalid HTTPS URL".to_string())?;
    unsafe {
        let ua = wide(&format!("lucent-rust/{}", CURRENT_VERSION));
        let session = WinHttpOpen(
            ua.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        );
        if session.is_null() {
            return Err("Could not initialize WinHTTP".to_string());
        }
        let _ = WinHttpSetTimeouts(session, 8000, 10000, 15000, 30000);

        let w_host = wide(host);
        let conn = WinHttpConnect(session, w_host.as_ptr(), 443, 0);
        if conn.is_null() {
            WinHttpCloseHandle(session);
            return Err("Could not connect to GitHub".to_string());
        }
        let w_get = wide("GET");
        let w_path = wide(path);
        let req = WinHttpOpenRequest(
            conn,
            w_get.as_ptr(),
            w_path.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        );
        if req.is_null() {
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
            return Err("Could not open HTTPS request".to_string());
        }
        if !accept.is_empty() {
            let hdr = wide(&format!("Accept: {}\r\n", accept));
            let _ = WinHttpAddRequestHeaders(req, hdr.as_ptr(), u32::MAX, WINHTTP_ADDREQ_FLAG_ADD);
        }

        let mut out = Vec::new();
        let res = if WinHttpSendRequest(req, null(), 0, null(), 0, 0, 0) != 0
            && WinHttpReceiveResponse(req, null_mut()) != 0
        {
            let mut status: u32 = 0;
            let mut sz = std::mem::size_of::<u32>() as u32;
            let got_status = WinHttpQueryHeaders(
                req,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                &mut status as *mut u32 as *mut c_void,
                &mut sz,
                null_mut(),
            ) != 0;
            if !got_status || !(200..300).contains(&status) {
                Err(format!("GitHub returned HTTP {}", status))
            } else {
                const CONTENT_LENGTH: u32 = 5;
                let mut total = 0u32;
                let got_length = WinHttpQueryHeaders(
                    req, CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER, null(),
                    (&mut total as *mut u32).cast(), &mut sz, null_mut(),
                ) != 0;
                let mut buf = [0u8; 16384];
                let mut last_percent = 0;
                loop {
                    let mut read: u32 = 0;
                    if WinHttpReadData(
                        req,
                        buf.as_mut_ptr() as *mut c_void,
                        buf.len() as u32,
                        &mut read,
                    ) == 0
                    {
                        WinHttpCloseHandle(req);
                        WinHttpCloseHandle(conn);
                        WinHttpCloseHandle(session);
                        return Err("Download was interrupted".to_string());
                    }
                    if read == 0 {
                        break;
                    }
                    if out.len() + read as usize > max_bytes {
                        WinHttpCloseHandle(req);
                        WinHttpCloseHandle(conn);
                        WinHttpCloseHandle(session);
                        return Err("Download exceeded safety size limit".to_string());
                    }
                    out.extend_from_slice(&buf[..read as usize]);
                    if got_length && total > 0 {
                        let percent = (out.len() * 85 / total as usize).min(85);
                        if percent > last_percent {
                            on_progress(percent);
                            last_percent = percent;
                        }
                    }
                }
                if got_length && out.len() != total as usize {
                    Err("Download was incomplete".to_string())
                } else {
                    Ok(out)
                }
            }
        } else {
            Err("Network error contacting GitHub".to_string())
        };

        WinHttpCloseHandle(req);
        WinHttpCloseHandle(conn);
        WinHttpCloseHandle(session);
        res
    }
}

/// Computes lowercase hex SHA-256 digest using Windows CNG (`bcrypt.dll`, zero crates).
pub fn sha256_hex(data: &[u8]) -> Option<String> {
    unsafe {
        let alg_name = wide("SHA256");
        let mut alg: *mut c_void = null_mut();
        if BCryptOpenAlgorithmProvider(&mut alg, alg_name.as_ptr(), null(), 0) != 0 || alg.is_null()
        {
            return None;
        }
        let mut hash: *mut c_void = null_mut();
        let mut digest = [0u8; 32];
        let ok = BCryptCreateHash(alg, &mut hash, null_mut(), 0, null_mut(), 0, 0) == 0
            && !hash.is_null()
            && BCryptHashData(hash, data.as_ptr(), data.len() as u32, 0) == 0
            && BCryptFinishHash(hash, digest.as_mut_ptr(), digest.len() as u32, 0) == 0;
        if !hash.is_null() {
            let _ = BCryptDestroyHash(hash);
        }
        let _ = BCryptCloseAlgorithmProvider(alg, 0);
        if ok {
            let mut s = String::with_capacity(64);
            for b in digest {
                s.push_str(&format!("{:02x}", b));
            }
            Some(s)
        } else {
            None
        }
    }
}

pub fn parse_semver(tag: &str) -> Option<(u32, u32, u32)> {
    let clean = tag.trim().trim_start_matches(['v', 'V']);
    let core = clean.split(['-', '+']).next().unwrap_or(clean);
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    Some((major, minor, patch))
}

fn extract_json_str_after(json: &str, key: &str, start_pos: usize) -> Option<(String, usize)> {
    let pat = format!("\"{}\"", key);
    let rel = json[start_pos..].find(&pat)?;
    let mut i = start_pos + rel + pat.len();
    let bytes = json.as_bytes();
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b':' || bytes[i] == b'\t' || bytes[i] == b'\r' || bytes[i] == b'\n') {
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b'"' {
        return None;
    }
    i += 1;
    let mut out = String::new();
    while i < bytes.len() {
        let ch = bytes[i];
        if ch == b'\\' && i + 1 < bytes.len() {
            i += 1;
            match bytes[i] {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'n' => out.push('\n'),
                b'r' => {}
                b't' => out.push(' '),
                other => out.push(other as char),
            }
            i += 1;
        } else if ch == b'"' {
            return Some((out, i + 1));
        } else {
            let s = &json[i..];
            if let Some(c) = s.chars().next() {
                out.push(c);
                i += c.len_utf8();
            } else {
                break;
            }
        }
    }
    None
}

struct ReleaseInfo {
    tag: String,
    exe_url: String,
    sha_url: Option<String>,
    notes: String,
}

fn fetch_latest_release() -> Result<ReleaseInfo, String> {
    let raw = https_get_bytes(
        "https://api.github.com/repos/ELith03/lucent-rust/releases/latest",
        "application/vnd.github+json",
        512 * 1024,
    )?;
    let json = String::from_utf8(raw).map_err(|_| "Invalid UTF-8 from GitHub API".to_string())?;
    let (tag, _) = extract_json_str_after(&json, "tag_name", 0)
        .ok_or_else(|| "Could not parse latest release tag".to_string())?;
    let notes = extract_json_str_after(&json, "body", 0)
        .map(|(b, _)| {
            let trimmed: String = b
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .take(5)
                .collect::<Vec<_>>()
                .join("\n");
            if trimmed.chars().count() > 260 {
                format!("{}...", trimmed.chars().take(257).collect::<String>())
            } else {
                trimmed
            }
        })
        .unwrap_or_default();

    let mut exe_url = String::new();
    let mut sha_url: Option<String> = None;
    let mut cursor = 0usize;
    while let Some((url, next)) = extract_json_str_after(&json, "browser_download_url", cursor) {
        cursor = next;
        let low = url.to_ascii_lowercase();
        if low.ends_with("/lucent-rust.exe") {
            exe_url = url;
        } else if low.ends_with("sha256sums.txt") || low.ends_with(".sha256") {
            sha_url = Some(url);
        }
    }

    Ok(ReleaseInfo {
        tag,
        exe_url,
        sha_url,
        notes,
    })
}

/// Returns `true` if `lucent-rust.old.exe` sits beside the current executable (an in-flight self-update).
pub fn has_pending_old_exe() -> bool {
    std::env::current_exe()
        .map(|cur| cur.with_file_name("lucent-rust.old.exe").is_file())
        .unwrap_or(false)
}

/// Removes any leftover `lucent-rust.old.exe` from a previous self-update cleanly on startup.
pub fn cleanup_stale_old_exe() {
    if let Ok(cur) = std::env::current_exe() {
        let old = cur.with_file_name("lucent-rust.old.exe");
        if old.is_file() {
            // Brief retry while Windows finishes tearing down the exiting old process image handle
            for _ in 0..8 {
                if std::fs::remove_file(&old).is_ok() || !old.is_file() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(80));
            }
        }
        let staged = cur.with_file_name("lucent-rust.new.exe");
        if staged.is_file() {
            let _ = std::fs::remove_file(staged);
        }
    }
}

fn show_msg(title: &str, body: &str, flags: u32) -> i32 {
    let wt = wide(title);
    let wb = wide(body);
    unsafe { MessageBoxW(null_mut(), wb.as_ptr(), wt.as_ptr(), flags | MB_TOPMOST) }
}

pub fn show_update_complete() {
    std::thread::spawn(|| {
        show_msg(
            "Update complete",
            &format!("Lucent Rust v{} is ready to use.", CURRENT_VERSION),
            MB_OK | MB_ICONINFORMATION,
        );
    });
}

pub fn show_restart_failed() {
    show_msg("Lucent Rust", "Lucent Rust couldn’t restart. Close any open copy and open Lucent Rust again.", MB_OK | MB_ICONERROR);
}

pub fn wait_for_previous_process(pid: u32) -> bool {
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if process.is_null() {
            // A process that has already exited needs no wait. The singleton
            // mutex also guards cases where Windows denies access to it.
            return true;
        }
        let exited = WaitForSingleObject(process, 15_000) == WAIT_OBJECT_0;
        CloseHandle(process);
        exited
    }
}

fn verify_sha256_against_manifest(exe_bytes: &[u8], manifest_url: &str) -> Result<(), String> {
    let raw = https_get_bytes(manifest_url, "*/*", 64 * 1024)?;
    let text = String::from_utf8_lossy(&raw);
    let expected = text
        .lines()
        .find_map(|line| {
            let mut parts = line.split_whitespace();
            let hash = parts.next()?;
            let file = parts.next().unwrap_or("");
            if hash.len() == 64
                && hash.chars().all(|c| c.is_ascii_hexdigit())
                && (file.is_empty() || file.to_ascii_lowercase().contains("lucent-rust.exe"))
            {
                Some(hash.to_ascii_lowercase())
            } else {
                None
            }
        });
    if let Some(exp) = expected {
        let actual = sha256_hex(exe_bytes).ok_or_else(|| "SHA-256 computation failed".to_string())?;
        if actual != exp {
            return Err(format!(
                "SHA-256 checksum mismatch!\nExpected: {}\nGot: {}",
                exp, actual
            ));
        }
    } else {
        return Err("Release checksum is missing or invalid".to_string());
    }
    Ok(())
}

/// Spawns an on-demand background thread that checks GitHub Releases, prompts the user if a
/// newer version exists, verifies SHA-256, swaps the executable, and relaunches cleanly.
pub fn check_for_updates_async(dock_hwnd: HWND) {
    if UPDATE_RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    let hwnd_raw = dock_hwnd as usize;
    std::thread::spawn(move || {
        let _active = UpdateGuard;
        let rel = match fetch_latest_release() {
            Ok(r) => r,
            Err(e) => {
                show_msg(
                    "Lucent Rust — Update Check",
                    &format!("Could not check for updates:\n\n{}", e),
                    MB_OK | MB_ICONERROR,
                );
                return;
            }
        };

        let cur = parse_semver(CURRENT_VERSION).unwrap_or((0, 0, 0));
        let latest = parse_semver(&rel.tag).unwrap_or((0, 0, 0));
        if latest <= cur {
            show_msg(
                "Lucent Rust — Up to Date",
                &format!(
                    "You are running the latest version (v{}).\nLatest GitHub release: {}",
                    CURRENT_VERSION, rel.tag
                ),
                MB_OK | MB_ICONINFORMATION,
            );
            return;
        }

        if rel.exe_url.is_empty() {
            show_msg(
                "Lucent Rust — Update Available",
                &format!(
                    "Version {} is out on GitHub (current: v{}), but its binary asset is still building.\nTry again in a minute!",
                    rel.tag, CURRENT_VERSION
                ),
                MB_OK | MB_ICONINFORMATION,
            );
            return;
        }

        let prompt = if rel.notes.is_empty() {
            format!(
                "A new version of Lucent Rust is available!\n\nCurrent: v{}\nLatest: {}\n\nDownload, verify, and install now?",
                CURRENT_VERSION, rel.tag
            )
        } else {
            format!(
                "A new version of Lucent Rust is available!\n\nCurrent: v{}\nLatest: {}\n\n{}\n\nDownload, verify, and install now?",
                CURRENT_VERSION, rel.tag, rel.notes
            )
        };
        if show_msg("Lucent Rust — Update Available", &prompt, MB_YESNO | MB_ICONINFORMATION)
            != IDYES
        {
            return;
        }

        let progress = progress::Progress::open(hwnd_raw as HWND, 0);
        let bytes = match https_get_with_progress(
            &rel.exe_url, "application/octet-stream", 16 * 1024 * 1024,
            |percent| progress.set(percent),
        )
        {
            Ok(b) => b,
            Err(e) => {
                drop(progress);
                show_msg(
                    "Lucent Rust — Download Failed",
                    &format!("Could not download {}:\n\n{}", rel.tag, e),
                    MB_OK | MB_ICONERROR,
                );
                return;
            }
        };
        progress.set(85);

        // Sanity-check PE header (`MZ`) & minimum size
        if bytes.len() < 100 * 1024 || &bytes[..2] != b"MZ" {
            drop(progress);
            show_msg(
                "Lucent Rust — Download Invalid",
                "Downloaded file was not a valid Windows executable. Update aborted.",
                MB_OK | MB_ICONERROR,
            );
            return;
        }

        if let Some(ref sha_url) = rel.sha_url {
            if let Err(e) = verify_sha256_against_manifest(&bytes, sha_url) {
                drop(progress);
                show_msg(
                    "Lucent Rust — Checksum Failed",
                    &format!("Security check failed; update aborted.\n\n{}", e),
                    MB_OK | MB_ICONERROR,
                );
                return;
            }
        }
        progress.set(92);

        let cur_exe: PathBuf = match std::env::current_exe() {
            Ok(p) => p,
            Err(e) => {
                drop(progress);
                show_msg(
                    "Lucent Rust — Update Failed",
                    &format!("Could not locate current executable: {}", e),
                    MB_OK | MB_ICONERROR,
                );
                return;
            }
        };
        let new_exe = cur_exe.with_file_name("lucent-rust.new.exe");
        let old_exe = cur_exe.with_file_name("lucent-rust.old.exe");

        if let Err(e) = std::fs::write(&new_exe, &bytes) {
            drop(progress);
            show_msg(
                "Lucent Rust — Write Failed",
                &format!("Could not write staged update:\n\n{}", e),
                MB_OK | MB_ICONERROR,
            );
            return;
        }

        let _ = std::fs::remove_file(&old_exe);
        if let Err(e) = std::fs::rename(&cur_exe, &old_exe) {
            drop(progress);
            let _ = std::fs::remove_file(&new_exe);
            show_msg(
                "Lucent Rust — Replace Failed",
                &format!("Could not stage existing executable:\n\n{}", e),
                MB_OK | MB_ICONERROR,
            );
            return;
        }
        if let Err(e) = std::fs::rename(&new_exe, &cur_exe) {
            drop(progress);
            let _ = std::fs::rename(&old_exe, &cur_exe);
            show_msg(
                "Lucent Rust — Replace Failed",
                &format!("Could not activate new executable:\n\n{}", e),
                MB_OK | MB_ICONERROR,
            );
            return;
        }
        progress.set(98);
        drop(progress);

        // Launch the newly installed binary detached from any parent/Task Scheduler Job Object
        // via ShellExecuteW (with `--after-update` so it waits cleanly for our mutex release),
        // then ask the old instance to exit!
        let w_open = wide("open");
        let w_exe = wide(&cur_exe.to_string_lossy());
        let previous_pid = std::process::id().to_string();
        let w_args = wide(&format!("--after-update {previous_pid}"));
        let w_dir = cur_exe
            .parent()
            .map(|p| wide(&p.to_string_lossy()))
            .unwrap_or_else(|| wide(""));
        let launched = unsafe {
            (ShellExecuteW(
                null_mut(),
                w_open.as_ptr(),
                w_exe.as_ptr(),
                w_args.as_ptr(),
                if w_dir.len() > 1 { w_dir.as_ptr() } else { null() },
                SW_SHOWNORMAL,
            ) as isize)
                > 32
        };
        let launched = launched || {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
            std::process::Command::new(&cur_exe)
                .args(["--after-update", &previous_pid])
                .creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB)
                .spawn()
                .or_else(|_| {
                    std::process::Command::new(&cur_exe)
                        .args(["--after-update", &previous_pid])
                        .spawn()
                })
                .is_ok()
        };
        if !launched {
            let rollback = std::fs::rename(&cur_exe, &new_exe)
                .and_then(|_| std::fs::rename(&old_exe, &cur_exe));
            if rollback.is_ok() {
                let _ = std::fs::remove_file(&new_exe);
            }
            let message = if rollback.is_ok() {
                "The update couldn’t start. Your previous version is still running."
            } else {
                "The update couldn’t start. Keep Lucent Rust open and reinstall it from GitHub."
            };
            show_msg("Lucent Rust", message, MB_OK | MB_ICONERROR);
            return;
        }
        if unsafe { PostMessageW(hwnd_raw as HWND, WM_CLOSE, 0, 0) } != 0 {
            // Keep the Update menu guarded until this process exits.
            std::mem::forget(_active);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_semver_and_computes_sha256() {
        assert_eq!(parse_semver("v2.7.0"), Some((2, 7, 0)));
        assert_eq!(parse_semver("2.6.1"), Some((2, 6, 1)));
        assert!(parse_semver("v2.7.0") > parse_semver("2.6.1"));
        // SHA-256("") == e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
        assert_eq!(
            sha256_hex(b"").as_deref(),
            Some("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
        );
    }
}
