//! Pure-Rust live synced lyrics fetcher using the free, no-auth LRCLIB API (`https://lrclib.net`).
//! Zero external crates, on-demand WinHTTP only when lyrics are enabled and a track changes,
//! and ~0 KB idle RAM when off or paused.

use std::ffi::c_void;
use std::ptr::{null, null_mut};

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

const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;

/// Synced LRC lyrics for the currently playing track.
#[derive(Clone, Debug, Default)]
pub struct TrackLyrics {
    pub lines: Vec<(u64, String)>, // (timestamp_ms, lyric_text) sorted ascending
    pub plain_fallback: Option<String>,
}

impl TrackLyrics {
    /// Returns the active lyric line for `pos_ms` (slightly led by +180ms for snappy sing-along feel).
    pub fn line_at(&self, pos_ms: u64) -> Option<&str> {
        if self.lines.is_empty() {
            return self.plain_fallback.as_deref();
        }
        let target = pos_ms.saturating_add(180);
        let idx = self.lines.partition_point(|(ts, _)| *ts <= target);
        if idx == 0 {
            // Before the first lyric timestamp, show a subtle intro hint if first line is within 6s
            if let Some((first_ts, first_txt)) = self.lines.first() {
                if *first_ts <= target.saturating_add(6_000) {
                    return Some(first_txt.as_str());
                }
            }
            return None;
        }
        let txt = self.lines[idx - 1].1.trim();
        if txt.is_empty() {
            None
        } else {
            Some(txt)
        }
    }
}

/// Decides whether the current media session looks like a music track when Lyrics Mode is `Auto`.
pub fn looks_like_song(source_app: &str, title: &str, artist: &str, duration_ms: u64) -> bool {
    let src = source_app.to_ascii_lowercase();
    if src.contains("spotify")
        || src.contains("music")
        || src.contains("tidal")
        || src.contains("deezer")
        || src.contains("foobar")
        || src.contains("aimp")
        || src.contains("itunes")
        || src.contains("applemusic")
    {
        return true;
    }
    let tl = title.to_ascii_lowercase();
    let al = artist.to_ascii_lowercase();
    if tl.contains("lyrics")
        || tl.contains("official audio")
        || tl.contains("official music video")
        || tl.contains("official mv")
        || tl.contains("music video")
        || tl.contains("visualizer")
        || al.ends_with("- topic")
        || al.contains("vevo")
    {
        return true;
    }
    // Songs on YouTube typically sit between 1 min and 9 min and use "Artist - Title"
    if (55_000..=540_000).contains(&duration_ms) && (title.contains(" - ") || !artist.is_empty()) {
        // Skip obvious tech talks / podcasts / tutorials
        let non_song = [
            "tutorial", "review", "podcast", "claude ", "gpt-", "gemini ", "unboxing",
            "walkthrough", "gameplay", "explained", "news", "livestream", "stream ",
            "coding", "programming", "vs ", "how to ", "why ", "episode ", "ep.",
        ];
        if !non_song.iter().any(|kw| tl.contains(kw)) {
            return title.contains(" - ") || duration_ms <= 360_000;
        }
    }
    false
}

/// Cleans YouTube / Spotify track title & artist into `(artist, track)` for high-hit-rate LRCLIB queries.
pub fn clean_artist_track(raw_title: &str, raw_artist: &str) -> (String, String) {
    let strip_noise = |s: &str| -> String {
        let mut out = String::with_capacity(s.len());
        let mut depth_paren = 0u32;
        let mut depth_brack = 0u32;
        let mut buf = String::new();

        let is_noise_group = |g: &str| -> bool {
            let l = g.to_ascii_lowercase();
            [
                "lyric", "official", "video", "audio", "mv", "m/v", "hd", "4k", "hq",
                "visualizer", "visualiser", "remaster", "prod.", "feat.", "ft.", "live",
                "sub ", "eng sub", "karaoke", "color coded", "slowed", "reverb", "sped up",
                "explicit", "clean", "radio edit",
            ]
            .iter()
            .any(|k| l.contains(k))
        };

        for ch in s.chars() {
            match ch {
                '(' if depth_brack == 0 => {
                    if depth_paren == 0 {
                        buf.clear();
                    } else {
                        buf.push(ch);
                    }
                    depth_paren += 1;
                }
                ')' if depth_paren > 0 && depth_brack == 0 => {
                    depth_paren -= 1;
                    if depth_paren == 0 {
                        if !is_noise_group(&buf) {
                            out.push('(');
                            out.push_str(&buf);
                            out.push(')');
                        }
                        buf.clear();
                    } else {
                        buf.push(ch);
                    }
                }
                '[' if depth_paren == 0 => {
                    if depth_brack == 0 {
                        buf.clear();
                    } else {
                        buf.push(ch);
                    }
                    depth_brack += 1;
                }
                ']' if depth_brack > 0 && depth_paren == 0 => {
                    depth_brack -= 1;
                    if depth_brack == 0 {
                        if !is_noise_group(&buf) {
                            out.push('[');
                            out.push_str(&buf);
                            out.push(']');
                        }
                        buf.clear();
                    } else {
                        buf.push(ch);
                    }
                }
                _ => {
                    if depth_paren > 0 || depth_brack > 0 {
                        buf.push(ch);
                    } else {
                        out.push(ch);
                    }
                }
            }
        }
        // Collapse extra whitespace and trailing pipes/slashes
        let mut cleaned = out.split_whitespace().collect::<Vec<_>>().join(" ");
        if let Some(idx) = cleaned.find(" | ") {
            cleaned.truncate(idx);
        }
        cleaned.trim().to_string()
    };

    let t_clean = strip_noise(raw_title);
    let mut a_clean = raw_artist.trim().to_string();
    if let Some(stripped) = a_clean
        .strip_suffix(" - Topic")
        .or_else(|| a_clean.strip_suffix(" - topic"))
    {
        a_clean = stripped.trim().to_string();
    }
    if let Some(stripped) = a_clean.strip_suffix("VEVO") {
        if !stripped.trim().is_empty() {
            a_clean = stripped.trim().to_string();
        }
    }

    // Handle YouTube titles like "NIKI - lowkey (Lyrics)" uploaded by a channel like "Dan Music"
    for sep in [" - ", " – ", " — "] {
        if let Some((left, right)) = t_clean.split_once(sep) {
            let l = left.trim();
            let r = right.trim();
            if !l.is_empty() && !r.is_empty() {
                return (l.to_string(), r.to_string());
            }
        }
    }

    (a_clean, t_clean)
}

/// Parses standard `[mm:ss.xx]` / `[mm:ss.xxx]` synced LRC text into sorted `(ms, line)` pairs.
pub fn parse_lrc(lrc: &str) -> Vec<(u64, String)> {
    let mut out = Vec::new();
    for raw_line in lrc.lines() {
        let mut rest = raw_line.trim();
        let mut stamps = Vec::new();
        while let Some(after_open) = rest.strip_prefix('[') {
            let Some(close) = after_open.find(']') else {
                break;
            };
            let tag = &after_open[..close];
            if let Some(ms) = parse_lrc_timestamp(tag) {
                stamps.push(ms);
                rest = after_open[close + 1..].trim_start();
            } else {
                break;
            }
        }
        if !stamps.is_empty() {
            let text = rest.trim().to_string();
            for ms in stamps {
                out.push((ms, text.clone()));
            }
        }
    }
    out.sort_by_key(|(ms, _)| *ms);
    out
}

fn parse_lrc_timestamp(tag: &str) -> Option<u64> {
    let (m_s, sec_part) = tag.split_once(':')?;
    let mins: u64 = m_s.trim().parse().ok()?;
    let (s_s, frac_s) = match sec_part.split_once('.') {
        Some((a, b)) => (a, b),
        None => (sec_part, "0"),
    };
    let secs: u64 = s_s.trim().parse().ok()?;
    let f_trim = frac_s.trim();
    let frac_ms: u64 = match f_trim.len() {
        0 => 0,
        1 => f_trim.parse::<u64>().ok()? * 100,
        2 => f_trim.parse::<u64>().ok()? * 10,
        _ => f_trim[..3].parse::<u64>().ok()?,
    };
    Some(mins * 60_000 + secs * 1_000 + frac_ms)
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push_str("%20"),
            _ => {
                out.push('%');
                let hi = b >> 4;
                let lo = b & 0x0F;
                out.push(if hi < 10 { (b'0' + hi) as char } else { (b'A' + hi - 10) as char });
                out.push(if lo < 10 { (b'0' + lo) as char } else { (b'A' + lo - 10) as char });
            }
        }
    }
    out
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn winhttp_get_lrclib(path_and_query: &str) -> Option<String> {
    unsafe {
        let ua = wide_z("lucent-rust/2.10 (https://github.com/ELith03/lucent-rust)");
        let session = WinHttpOpen(
            ua.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        );
        if session.is_null() {
            return None;
        }
        let _ = WinHttpSetTimeouts(session, 3000, 3500, 4000, 5000);
        let host = wide_z("lrclib.net");
        let conn = WinHttpConnect(session, host.as_ptr(), 443, 0);
        if conn.is_null() {
            WinHttpCloseHandle(session);
            return None;
        }
        let verb = wide_z("GET");
        let path = wide_z(path_and_query);
        let req = WinHttpOpenRequest(
            conn,
            verb.as_ptr(),
            path.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        );
        if req.is_null() {
            WinHttpCloseHandle(conn);
            WinHttpCloseHandle(session);
            return None;
        }

        let mut body = Vec::new();
        let ok = WinHttpSendRequest(req, null(), 0, null(), 0, 0, 0) != 0
            && WinHttpReceiveResponse(req, null_mut()) != 0;
        if ok {
            let mut status = 0u32;
            let mut st_sz = std::mem::size_of::<u32>() as u32;
            let _ = WinHttpQueryHeaders(
                req,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                &mut status as *mut u32 as *mut c_void,
                &mut st_sz,
                null_mut(),
            );
            if status == 200 {
                let mut chunk = [0u8; 4096];
                while body.len() < 128 * 1024 {
                    let mut read = 0u32;
                    if WinHttpReadData(
                        req,
                        chunk.as_mut_ptr() as *mut c_void,
                        chunk.len() as u32,
                        &mut read,
                    ) == 0
                        || read == 0
                    {
                        break;
                    }
                    body.extend_from_slice(&chunk[..read as usize]);
                }
            }
        }
        WinHttpCloseHandle(req);
        WinHttpCloseHandle(conn);
        WinHttpCloseHandle(session);

        if body.is_empty() {
            None
        } else {
            String::from_utf8(body).ok()
        }
    }
}

/// Extracts a JSON string field value (handling `\n`, `\"`, `\\`, `\uXXXX`) with zero external crates.
fn extract_json_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut search_from = 0usize;
    while let Some(rel) = json[search_from..].find(&needle) {
        let mut i = search_from + rel + needle.len();
        let bytes = json.as_bytes();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b':' {
            search_from = i;
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        if json[i..].starts_with("null") {
            search_from = i + 4;
            continue;
        }
        if bytes[i] != b'"' {
            search_from = i + 1;
            continue;
        }
        i += 1;
        let mut out = String::new();
        let chars: Vec<char> = json[i..].chars().collect();
        let mut ci = 0usize;
        while ci < chars.len() {
            let ch = chars[ci];
            if ch == '"' {
                return Some(out);
            }
            if ch == '\\' && ci + 1 < chars.len() {
                ci += 1;
                match chars[ci] {
                    'n' => out.push('\n'),
                    'r' => {}
                    't' => out.push('\t'),
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'u' if ci + 4 < chars.len() => {
                        let hex: String = chars[ci + 1..ci + 5].iter().collect();
                        if let Ok(code) = u16::from_str_radix(&hex, 16) {
                            if let Some(uc) = char::from_u32(code as u32) {
                                out.push(uc);
                            }
                        }
                        ci += 4;
                    }
                    other => out.push(other),
                }
            } else {
                out.push(ch);
            }
            ci += 1;
        }
        return None;
    }
    None
}

/// Fetches synced LRC lyrics from LRCLIB for `(raw_title, raw_artist, duration_ms)`.
pub fn fetch_lyrics(raw_title: &str, raw_artist: &str, duration_ms: u64) -> Option<TrackLyrics> {
    let (artist, track) = clean_artist_track(raw_title, raw_artist);
    if track.is_empty() {
        return None;
    }

    // 1. Exact `/api/get` lookup when both artist & track are known
    let mut json_opt = if !artist.is_empty() {
        let mut path = format!(
            "/api/get?artist_name={}&track_name={}",
            url_encode(&artist),
            url_encode(&track)
        );
        if duration_ms > 20_000 {
            let secs = duration_ms / 1000;
            path.push_str(&format!("&duration={secs}"));
        }
        winhttp_get_lrclib(&path)
    } else {
        None
    };

    // 2. Fallback to `/api/search?q=...` (catches remixes, channel uploads, slight duration diffs)
    if json_opt.is_none()
        || json_opt
            .as_deref()
            .and_then(|j| extract_json_string(j, "syncedLyrics"))
            .is_none()
    {
        let query = if artist.is_empty() {
            track.clone()
        } else {
            format!("{artist} {track}")
        };
        let search_path = format!("/api/search?q={}", url_encode(&query));
        if let Some(search_json) = winhttp_get_lrclib(&search_path) {
            if extract_json_string(&search_json, "syncedLyrics").is_some()
                || json_opt.is_none()
            {
                json_opt = Some(search_json);
            }
        }
    }

    let json = json_opt?;
    if let Some(synced) = extract_json_string(&json, "syncedLyrics") {
        let lines = parse_lrc(&synced);
        if !lines.is_empty() {
            return Some(TrackLyrics {
                lines,
                plain_fallback: None,
            });
        }
    }
    if let Some(plain) = extract_json_string(&json, "plainLyrics") {
        let first_line = plain
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(|s| s.to_string());
        if first_line.is_some() {
            return Some(TrackLyrics {
                lines: Vec::new(),
                plain_fallback: first_line,
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_youtube_titles_and_parses_synced_lrc() {
        let (a, t) = clean_artist_track("NIKI - lowkey (Lyrics)", "Dan Music");
        assert_eq!(a, "NIKI");
        assert_eq!(t, "lowkey");

        let (a2, t2) = clean_artist_track("Blinding Lights (Official Audio)", "The Weeknd - Topic");
        assert_eq!(a2, "The Weeknd");
        assert_eq!(t2, "Blinding Lights");

        let lrc = "[00:07.97] Line one\n[00:12.43] Line two\n";
        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].0, 7_970);
        assert_eq!(lines[1].0, 12_430);

        let tl = TrackLyrics {
            lines,
            plain_fallback: None,
        };
        assert_eq!(tl.line_at(8_000), Some("Line one"));
        assert_eq!(tl.line_at(12_500), Some("Line two"));
    }
}
