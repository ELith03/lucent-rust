//! Ultra-lightweight pure-Rust AI Limit & Quota Monitor for Windows 11.
//! - Zero external crates (reuses Win32 `winhttp.dll` dynamically loaded on demand -> 0 B idle).
//! - Zero background network traffic when the popup is closed.
//! - Dynamically renders whatever quota windows each provider's live API returns:
//!   1. ChatGPT / Codex  (`%USERPROFILE%\.codex\auth.json` -> `chatgpt.com/backend-api/wham/usage`)
//!   2. Antigravity      (`agy usage --json` -> `command.data.groups[].buckets[]`)
//!   3. Claude           (`%USERPROFILE%\.claude\.credentials.json` -> `api.anthropic.com/api/oauth/usage`)
//!   4. Grok (xAI API)   (xAI Management Key + Team ID -> `management-api.x.ai/v1/billing/teams/{id}/prepaid/balance`)

use std::collections::HashMap;
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AiProvider {
    Codex = 0,
    Antigravity = 1,
    Claude = 2,
    Grok = 3,
}

impl AiProvider {
    pub const ALL: [AiProvider; 4] = [
        AiProvider::Codex,
        AiProvider::Antigravity,
        AiProvider::Claude,
        AiProvider::Grok,
    ];

    pub fn idx(self) -> usize {
        self as usize
    }

    pub fn id_str(self) -> &'static str {
        match self {
            AiProvider::Codex => "codex",
            AiProvider::Antigravity => "antigravity",
            AiProvider::Claude => "claude",
            AiProvider::Grok => "grok",
        }
    }

    pub fn from_id(s: &str) -> Option<Self> {
        match s.trim() {
            "codex" => Some(AiProvider::Codex),
            "antigravity" => Some(AiProvider::Antigravity),
            "claude" => Some(AiProvider::Claude),
            "grok" => Some(AiProvider::Grok),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            AiProvider::Codex => "ChatGPT / Codex",
            AiProvider::Antigravity => "Antigravity",
            AiProvider::Claude => "Claude",
            AiProvider::Grok => "Grok (xAI)",
        }
    }

    pub fn accent(self) -> [u8; 4] {
        match self {
            AiProvider::Codex => [34, 211, 152, 255],       // Emerald
            AiProvider::Antigravity => [64, 174, 255, 255], // Electric Blue
            AiProvider::Claude => [238, 140, 96, 255],      // Warm Terracotta
            AiProvider::Grok => [196, 212, 236, 255],       // Silver Ice
        }
    }

    pub fn auth_hint(self) -> &'static str {
        match self {
            AiProvider::Codex => "Uses ~/.codex/auth.json (codex login)",
            AiProvider::Antigravity => "Uses Antigravity CLI (agy usage --json)",
            AiProvider::Claude => "Uses Claude Code OAuth (claude login)",
            AiProvider::Grok => "xAI Management Key (console.x.ai)",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AuthStatus {
    Detected,
    Missing,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PaceKind {
    Chill,
    OnPace,
    Fast,
}

impl PaceKind {
    pub fn label(self) -> &'static str {
        match self {
            PaceKind::Chill => "Chill",
            PaceKind::OnPace => "On Pace",
            PaceKind::Fast => "Fast",
        }
    }

    pub fn colors(self) -> ([u8; 4], [u8; 4]) {
        match self {
            PaceKind::Chill => ([46, 204, 113, 52], [134, 248, 176, 255]),
            PaceKind::OnPace => ([10, 132, 255, 56], [156, 214, 255, 255]),
            PaceKind::Fast => ([255, 132, 72, 66], [255, 198, 138, 255]),
        }
    }
}

#[derive(Clone, Debug)]
pub struct QuotaBar {
    pub label: String,
    pub rem_pct: Option<f32>, // 0.0..=100.0 remaining capacity (None = text-only readout)
    pub value_text: String,   // e.g. "94% left", "$48.50 left"
    pub reset_text: String,   // e.g. "Resets in 3h 18m"
    pub reset_at_unix: Option<u64>,
    pub window_secs: Option<u64>,
    pub delta_pct: Option<i32>,
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl QuotaBar {
    /// Returns a live countdown string computed locally from `reset_at_unix` (zero network!).
    pub fn live_reset_text(&self, now_unix: u64) -> String {
        if let Some(rst) = self.reset_at_unix {
            if rst > now_unix {
                return format_countdown_secs((rst - now_unix) as i64);
            } else {
                return "Reset ready".to_string();
            }
        }
        self.reset_text.clone()
    }

    /// Computes burn-rate pace relative to elapsed window time (returns None when full/idle or no window).
    pub fn pace_info(&self, now_unix: u64) -> Option<PaceKind> {
        let rem = self.rem_pct?;
        let used = (100.0 - rem).clamp(0.0, 100.0);
        if used < 5.0 {
            return None;
        }
        let win = self.window_secs? as f64;
        let rst = self.reset_at_unix?;
        if win < 600.0 || rst <= now_unix {
            return None;
        }
        let rem_secs = (rst - now_unix) as f64;
        if rem_secs >= win {
            return None;
        }
        let elapsed_frac = ((win - rem_secs) / win).clamp(0.05, 1.0);
        let used_frac = (used as f64) / 100.0;
        let ratio = used_frac / elapsed_frac;
        if ratio > 1.35 || (rem <= 15.0 && rem_secs > win * 0.25) {
            Some(PaceKind::Fast)
        } else if ratio < 0.72 {
            Some(PaceKind::Chill)
        } else {
            Some(PaceKind::OnPace)
        }
    }
}

/// Computes cumulative session percentage deltas (`-6%` burn / `+84%` reset) between previous and fresh bars.
/// Preserves the active session delta on unchanged refreshes so both opt-in delta tags and
/// recently-used active-pool dot detection remain stable across consecutive polls.
pub fn apply_session_deltas(prev: &ProviderQuota, next: &mut ProviderQuota) {
    if !prev.connected || prev.bars.is_empty() {
        return;
    }
    for nb in &mut next.bars {
        let Some(new_p) = nb.rem_pct else {
            continue;
        };
        if let Some(pb) = prev.bars.iter().find(|b| b.label == nb.label) {
            if let Some(old_p) = pb.rem_pct {
                let diff = new_p.round() as i32 - old_p.round() as i32;
                if diff > 0 {
                    nb.delta_pct = Some(diff);
                } else if diff < 0 {
                    let prev_neg = pb.delta_pct.filter(|&d| d < 0).unwrap_or(0);
                    nb.delta_pct = Some((prev_neg + diff).clamp(-100, -1));
                } else {
                    nb.delta_pct = pb.delta_pct;
                }
            }
        }
    }
}

fn is_window_tag(s: &str) -> bool {
    let low = s.trim().to_ascii_lowercase();
    matches!(
        low.as_str(),
        "5h" | "5h session" | "weekly" | "weekly (all)" | "daily" | "monthly" | "session" | "7d" | "24h"
    )
}

fn bar_group_key(label: &str) -> &str {
    if let Some((left, right)) = label.rsplit_once(" · ") {
        if is_window_tag(right) {
            return left.trim();
        }
        if is_window_tag(left) {
            return right.trim();
        }
        return label.trim();
    }
    ""
}

fn is_weekly_bar(bar: &QuotaBar) -> bool {
    if bar.window_secs.is_some_and(|w| w >= 5 * 86_400) {
        return true;
    }
    let low = bar.label.to_ascii_lowercase();
    low.contains("week") || low.contains("7d")
}

/// Smart "Active Pool" dock summary across enabled, non-collapsed providers:
/// - Skips collapsed/paused provider cards.
/// - If any model group's Weekly bar is at `0%`, that entire model group (`5h` + `Weekly`) is treated
///   as finished/inactive and excluded so the dock dot never stays stuck red for a spent pool.
/// - Skips any `0%` exhausted bar (if every pool is `0%`, returns `None` -> no red dot).
/// - If a still-active (`> 0%`) bar dropped during this session (`delta_pct < 0`), prioritizes the
///   actively-used model over untouched idle pools.
/// - Respects `cfg.show_dock_dot` for the returned dot `%` while still returning the hover tooltip.
pub fn dock_ai_summary(cfg: &AiMonitorConfig, quotas: &[ProviderQuota; 4]) -> (Option<u32>, Option<String>) {
    let mut global_active_min: Option<u32> = None;
    let mut global_recent_min: Option<u32> = None;
    let mut parts: Vec<String> = Vec::new();
    let mut exhausted_groups: Vec<&str> = Vec::new();

    for p in AiProvider::ALL {
        if !cfg.enabled[p.idx()] || cfg.collapsed[p.idx()] {
            continue;
        }
        let q = &quotas[p.idx()];
        if !q.connected || q.bars.is_empty() {
            continue;
        }

        exhausted_groups.clear();
        for b in &q.bars {
            if is_weekly_bar(b) {
                if let Some(rem) = b.rem_pct {
                    if rem.clamp(0.0, 100.0).round() as u32 == 0 {
                        let gk = bar_group_key(&b.label);
                        if !exhausted_groups.contains(&gk) {
                            exhausted_groups.push(gk);
                        }
                    }
                }
            }
        }

        let mut prov_active_min: Option<u32> = None;
        let mut prov_recent_min: Option<u32> = None;

        for b in &q.bars {
            let Some(rem) = b.rem_pct else {
                continue;
            };
            let pct = rem.clamp(0.0, 100.0).round() as u32;
            if pct == 0 {
                continue;
            }
            let gk = bar_group_key(&b.label);
            if exhausted_groups.contains(&gk) {
                continue;
            }
            prov_active_min = Some(prov_active_min.map_or(pct, |cur| cur.min(pct)));
            if b.delta_pct.is_some_and(|d| d < 0) {
                prov_recent_min = Some(prov_recent_min.map_or(pct, |cur| cur.min(pct)));
            }
        }

        if let Some(m) = prov_recent_min {
            global_recent_min = Some(global_recent_min.map_or(m, |cur| cur.min(m)));
        }
        if let Some(m) = prov_active_min {
            global_active_min = Some(global_active_min.map_or(m, |cur| cur.min(m)));
        }
        if let Some(display_m) = prov_recent_min.or(prov_active_min) {
            let tag = match p {
                AiProvider::Codex => "Codex",
                AiProvider::Antigravity => "AGY",
                AiProvider::Claude => "Claude",
                AiProvider::Grok => "Grok",
            };
            parts.push(format!("{tag} {display_m}%"));
        }
    }

    let dot_pct = if cfg.show_dock_dot {
        global_recent_min.or(global_active_min)
    } else {
        None
    };
    let tip = if parts.is_empty() {
        None
    } else {
        Some(format!("AI Limits · {}", parts.join(" · ")))
    };
    (dot_pct, tip)
}

#[derive(Clone, Debug)]
pub struct ProviderQuota {
    pub provider: AiProvider,
    pub connected: bool,
    pub loading: bool,
    pub plan_badge: String,
    pub subtitle: String,
    pub bars: Vec<QuotaBar>,
    pub error: Option<String>,
    pub fetched_at: Option<Instant>,
}

impl ProviderQuota {
    pub fn empty(provider: AiProvider) -> Self {
        Self {
            provider,
            connected: false,
            loading: false,
            plan_badge: String::new(),
            subtitle: String::new(),
            bars: Vec::new(),
            error: None,
            fetched_at: None,
        }
    }
}

/// Persisted user configuration (`%APPDATA%\lucent-rust\ai_monitor.txt`).
/// Starts completely clean (all providers off) until the user chooses which ones to connect & show.
#[derive(Clone, Debug)]
pub struct AiMonitorConfig {
    pub enabled: [bool; 4],
    pub collapsed: [bool; 4],
    pub show_dock_dot: bool,
    pub show_delta: bool,
    pub show_pace: bool,
    pub xai_team_id: String,
    pub xai_mgmt_key: String,
}

impl Default for AiMonitorConfig {
    fn default() -> Self {
        Self {
            enabled: [false; 4],
            collapsed: [false; 4],
            show_dock_dot: true,
            show_delta: false,
            show_pace: false,
            xai_team_id: String::new(),
            xai_mgmt_key: String::new(),
        }
    }
}

impl AiMonitorConfig {
    pub fn any_enabled(&self) -> bool {
        self.enabled.iter().any(|&v| v)
    }

    pub fn enabled_providers(&self) -> Vec<AiProvider> {
        AiProvider::ALL
            .iter()
            .copied()
            .filter(|p| self.enabled[p.idx()])
            .collect()
    }
}

fn config_file() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(|p| PathBuf::from(p).join("lucent-rust").join("ai_monitor.txt"))
}

pub fn load_config() -> AiMonitorConfig {
    let mut cfg = AiMonitorConfig::default();
    if let Some(path) = config_file() {
        if let Ok(raw) = std::fs::read_to_string(path) {
            for line in raw.lines() {
                let Some((k, v)) = line.split_once('=') else {
                    continue;
                };
                match k.trim() {
                    "enabled" => {
                        for tok in v.split(',') {
                            if let Some(p) = AiProvider::from_id(tok) {
                                cfg.enabled[p.idx()] = true;
                            }
                        }
                    }
                    "collapsed" => {
                        for tok in v.split(',') {
                            if let Some(p) = AiProvider::from_id(tok) {
                                cfg.collapsed[p.idx()] = true;
                            }
                        }
                    }
                    "show_dock_dot" => cfg.show_dock_dot = v.trim() != "0" && !v.trim().eq_ignore_ascii_case("false"),
                    "show_delta" => cfg.show_delta = v.trim() == "1" || v.trim().eq_ignore_ascii_case("true"),
                    "show_pace" => cfg.show_pace = v.trim() == "1" || v.trim().eq_ignore_ascii_case("true"),
                    "xai_team_id" => cfg.xai_team_id = v.trim().to_string(),
                    "xai_mgmt_key" => cfg.xai_mgmt_key = v.trim().to_string(),
                    _ => {}
                }
            }
        }
    }
    cfg
}

pub fn save_config(cfg: &AiMonitorConfig) {
    if let Some(path) = config_file() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let enabled_list: Vec<&str> = cfg
            .enabled_providers()
            .into_iter()
            .map(|p| p.id_str())
            .collect();
        let collapsed_list: Vec<&str> = AiProvider::ALL
            .iter()
            .copied()
            .filter(|p| cfg.collapsed[p.idx()])
            .map(|p| p.id_str())
            .collect();
        let out = format!(
            "enabled={}\ncollapsed={}\nshow_dock_dot={}\nshow_delta={}\nshow_pace={}\nxai_team_id={}\nxai_mgmt_key={}\n",
            enabled_list.join(","),
            collapsed_list.join(","),
            if cfg.show_dock_dot { 1 } else { 0 },
            if cfg.show_delta { 1 } else { 0 },
            if cfg.show_pace { 1 } else { 0 },
            cfg.xai_team_id.trim(),
            cfg.xai_mgmt_key.trim()
        );
        let _ = std::fs::write(path, out);
    }
}

fn user_profile_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(PathBuf::from)
}

fn codex_auth_path() -> Option<PathBuf> {
    user_profile_dir().map(|h| h.join(".codex").join("auth.json"))
}

fn claude_creds_path() -> Option<PathBuf> {
    user_profile_dir().map(|h| h.join(".claude").join(".credentials.json"))
}

const CLI_CACHE_TTL: Duration = Duration::from_secs(300);

fn cli_cache() -> &'static Mutex<HashMap<&'static str, (Option<PathBuf>, Instant)>> {
    static CACHE: OnceLock<Mutex<HashMap<&'static str, (Option<PathBuf>, Instant)>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn invalidate_cli_cache() {
    if let Ok(mut g) = cli_cache().lock() {
        g.clear();
    }
}

/// Instant O(1) lookup (< 0.1ms) in standard direct install directories — safe on the UI thread!
fn find_exe_in_fast_dirs(candidates: &[&str]) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::with_capacity(8);
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let l = PathBuf::from(local);
        dirs.push(l.join("agy").join("bin"));
        dirs.push(l.join("codex").join("bin"));
        dirs.push(l.join("Programs").join("Antigravity").join("bin"));
    }
    if let Some(home) = std::env::var_os("USERPROFILE") {
        let h = PathBuf::from(home);
        dirs.push(h.join(".local").join("bin"));
        dirs.push(h.join(".codex").join("bin"));
        dirs.push(h.join(".codex").join("plugins").join(".plugin-appserver"));
        dirs.push(h.join(".claude").join("bin"));
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        dirs.push(PathBuf::from(appdata).join("npm"));
    }
    for dir in dirs {
        for name in candidates {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn find_exe_on_path_uncached(candidates: &[&str]) -> Option<PathBuf> {
    // 1. Check fast known install dirs FIRST (~0.1ms) before slow %PATH% / extension scans!
    if let Some(p) = find_exe_in_fast_dirs(candidates) {
        return Some(p);
    }
    // 2. Check %PATH% entries
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in candidates {
                let p = dir.join(name);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    // 3. Also detect Codex CLI bundled inside VS Code / Antigravity OpenAI extension if present
    if let Some(home) = std::env::var_os("USERPROFILE") {
        let h = PathBuf::from(home);
        for ext_root in [
            h.join(".vscode").join("extensions"),
            h.join(".antigravity").join("extensions"),
        ] {
            if let Ok(rd) = std::fs::read_dir(&ext_root) {
                for entry in rd.flatten() {
                    let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    if name.starts_with("openai.chatgpt-") {
                        let bin_dir = entry.path().join("bin").join("windows-x86_64");
                        for cand in candidates {
                            let p = bin_dir.join(cand);
                            if p.is_file() {
                                return Some(p);
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

fn find_exe_on_path(candidates: &[&'static str]) -> Option<PathBuf> {
    let key = candidates.first().copied().unwrap_or("");
    if let Ok(g) = cli_cache().lock() {
        if let Some((path, at)) = g.get(key) {
            if at.elapsed() < CLI_CACHE_TTL {
                return path.clone();
            }
        }
    }
    let found = find_exe_on_path_uncached(candidates);
    if let Ok(mut g) = cli_cache().lock() {
        g.insert(key, (found.clone(), Instant::now()));
    }
    found
}

/// Zero-stall lookup safe on the UI thread: checks warm cache or fast direct dirs only (never scans %PATH%).
fn find_exe_fast_ui(candidates: &[&'static str]) -> Option<PathBuf> {
    let key = candidates.first().copied().unwrap_or("");
    if let Ok(g) = cli_cache().lock() {
        if let Some((path, at)) = g.get(key) {
            if at.elapsed() < CLI_CACHE_TTL {
                return path.clone();
            }
        }
    }
    let found = find_exe_in_fast_dirs(candidates);
    if found.is_some() {
        if let Ok(mut g) = cli_cache().lock() {
            g.insert(key, (found.clone(), Instant::now()));
        }
    }
    found
}

fn ps_single_quote_escape(p: &std::path::Path) -> String {
    p.display().to_string().replace('\'', "''")
}

/// Full CLI lookup (for background worker threads — checks fast dirs first, then %PATH%).
fn cli_installed(provider: AiProvider) -> bool {
    match provider {
        AiProvider::Codex => find_exe_on_path(&["codex.exe", "codex.cmd", "codex.bat"]).is_some(),
        AiProvider::Antigravity => find_exe_on_path(&["agy.exe", "agy.cmd", "agy.bat"]).is_some(),
        AiProvider::Claude => find_exe_on_path(&["claude.exe", "claude.cmd", "claude.bat"]).is_some(),
        AiProvider::Grok => true,
    }
}

/// Fast UI-thread check (< 0.2ms, never scans %PATH%) for whether a provider's CLI is installed.
pub fn cli_installed_fast(provider: AiProvider) -> bool {
    match provider {
        AiProvider::Codex => find_exe_fast_ui(&["codex.exe", "codex.cmd", "codex.bat"]).is_some(),
        AiProvider::Antigravity => find_exe_fast_ui(&["agy.exe", "agy.cmd", "agy.bat"]).is_some(),
        AiProvider::Claude => find_exe_fast_ui(&["claude.exe", "claude.cmd", "claude.bat"]).is_some(),
        AiProvider::Grok => true,
    }
}

/// Full check (safe on background threads; warms cache for UI thread).
pub fn warm_cli_cache() {
    let _ = find_exe_on_path(&["codex.exe", "codex.cmd", "codex.bat"]);
    let _ = find_exe_on_path(&["agy.exe", "agy.cmd", "agy.bat"]);
    let _ = find_exe_on_path(&["claude.exe", "claude.cmd", "claude.bat"]);
}

/// Fast local check (0 network, < 0.2ms, never scans %PATH%) for whether credentials/CLI are present.
pub fn detect_auth(provider: AiProvider, cfg: &AiMonitorConfig) -> AuthStatus {
    match provider {
        AiProvider::Codex => {
            if codex_auth_path().is_some_and(|p| p.is_file()) {
                AuthStatus::Detected
            } else {
                AuthStatus::Missing
            }
        }
        AiProvider::Antigravity => {
            if find_exe_fast_ui(&["agy.exe", "agy.cmd", "agy.bat"]).is_some() {
                AuthStatus::Detected
            } else {
                AuthStatus::Missing
            }
        }
        AiProvider::Claude => {
            if claude_creds_path().is_some_and(|p| p.is_file()) {
                AuthStatus::Detected
            } else {
                AuthStatus::Missing
            }
        }
        AiProvider::Grok => {
            let has_key = !cfg.xai_mgmt_key.trim().is_empty()
                || std::env::var("XAI_MANAGEMENT_KEY")
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false);
            let has_team = !cfg.xai_team_id.trim().is_empty()
                || std::env::var("XAI_TEAM_ID")
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false);
            if has_key && has_team {
                AuthStatus::Detected
            } else {
                AuthStatus::Missing
            }
        }
    }
}

/// Launches the official 1-click CLI installer + login flow in PowerShell (or direct login if installed).
pub fn launch_provider_login(provider: AiProvider) {
    invalidate_cli_cache();
    match provider {
        AiProvider::Codex => {
            if let Some(bin) = find_exe_on_path(&["codex.exe", "codex.cmd", "codex.bat"]) {
                let cmd = format!(
                    "Write-Host 'Signing in to ChatGPT / Codex...' -ForegroundColor Cyan; \
                     & '{}' login; \
                     Write-Host ''; Write-Host 'Done! Click Refresh in Lucent Rust AI Monitor.' -ForegroundColor Green",
                    ps_single_quote_escape(&bin)
                );
                let _ = Command::new("powershell.exe")
                    .args(["-NoExit", "-ExecutionPolicy", "Bypass", "-Command", &cmd])
                    .spawn();
            } else {
                let ps = "Write-Host 'Installing OpenAI Codex CLI via npm...' -ForegroundColor Cyan; \
                          if (-not (Get-Command npm -ErrorAction SilentlyContinue)) { \
                            Write-Host 'Installing Node.js LTS first...' -ForegroundColor Yellow; \
                            winget install --id OpenJS.NodeJS.LTS -e --accept-source-agreements --accept-package-agreements; \
                            $env:PATH = [Environment]::GetEnvironmentVariable('Path','Machine') + ';' + [Environment]::GetEnvironmentVariable('Path','User') + ';' + $env:PATH \
                          }; \
                          npm install -g @openai/codex; \
                          $env:PATH = (Join-Path $env:APPDATA 'npm') + ';' + $env:PATH; \
                          Write-Host ''; Write-Host 'Starting codex login...' -ForegroundColor Green; \
                          codex login; \
                          Write-Host 'Done! Click Refresh in Lucent Rust AI Monitor.' -ForegroundColor Green";
                let _ = Command::new("powershell.exe")
                    .args(["-NoExit", "-ExecutionPolicy", "Bypass", "-Command", ps])
                    .spawn();
            }
        }
        AiProvider::Antigravity => {
            if let Some(agy) = find_exe_on_path(&["agy.exe", "agy.cmd", "agy.bat"]) {
                let cmd = format!(
                    "Write-Host 'Sign in to Antigravity CLI, then click Refresh in Lucent Rust.' -ForegroundColor Cyan; & '{}'",
                    ps_single_quote_escape(&agy)
                );
                let _ = Command::new("powershell.exe")
                    .args(["-NoExit", "-ExecutionPolicy", "Bypass", "-Command", &cmd])
                    .spawn();
            } else {
                let ps = "Write-Host 'Installing Google Antigravity CLI (agy)...' -ForegroundColor Cyan; \
                          irm https://antigravity.google/cli/install.ps1 | iex; \
                          $agy = Join-Path $env:LOCALAPPDATA 'agy\\bin\\agy.exe'; \
                          if (Test-Path $agy) { \
                            Write-Host ''; Write-Host 'Installed! Launching agy to sign in — then click Refresh in Lucent Rust.' -ForegroundColor Green; \
                            & $agy \
                          } else { \
                            Write-Host 'Restart terminal or check output above.' -ForegroundColor Yellow \
                          }";
                let _ = Command::new("powershell.exe")
                    .args(["-NoExit", "-ExecutionPolicy", "Bypass", "-Command", ps])
                    .spawn();
            }
        }
        AiProvider::Claude => {
            if let Some(bin) = find_exe_on_path(&["claude.exe", "claude.cmd", "claude.bat"]) {
                let cmd = format!("& '{}'", ps_single_quote_escape(&bin));
                let _ = Command::new("powershell.exe")
                    .args(["-NoExit", "-ExecutionPolicy", "Bypass", "-Command", &cmd])
                    .spawn();
            } else {
                let ps = "Write-Host 'Installing Claude Code CLI...' -ForegroundColor Cyan; \
                          irm https://claude.ai/install.ps1 | iex; \
                          $env:PATH = (Join-Path $env:USERPROFILE '.local\\bin') + ';' + [Environment]::GetEnvironmentVariable('Path','User') + ';' + $env:PATH; \
                          Write-Host ''; Write-Host 'Installed! Launching claude to sign in — then click Refresh in Lucent Rust.' -ForegroundColor Green; \
                          claude";
                let _ = Command::new("powershell.exe")
                    .args(["-NoExit", "-ExecutionPolicy", "Bypass", "-Command", ps])
                    .spawn();
            }
        }
        AiProvider::Grok => {
            crate::apps::launch_path("https://console.x.ai/");
        }
    }
}

/// Fetches live dynamic quota snapshot for a single provider (runs on a background thread).
pub fn fetch_provider(provider: AiProvider, cfg: &AiMonitorConfig) -> ProviderQuota {
    match provider {
        AiProvider::Codex => fetch_codex(),
        AiProvider::Antigravity => fetch_antigravity(),
        AiProvider::Claude => fetch_claude(),
        AiProvider::Grok => fetch_grok(cfg),
    }
}

// ============================================================================
// 1. ChatGPT / Codex Dynamic Quota Fetcher
// ============================================================================

fn fetch_codex() -> ProviderQuota {
    let mut out = ProviderQuota::empty(AiProvider::Codex);
    out.fetched_at = Some(Instant::now());

    let Some(path) = codex_auth_path() else {
        out.error = Some("Sign in with `codex login` to connect".to_string());
        return out;
    };
    let Ok(raw) = std::fs::read_to_string(&path) else {
        out.error = Some(if cli_installed(AiProvider::Codex) {
            "Not signed in · click Login".to_string()
        } else {
            "Codex CLI not installed · click Install".to_string()
        });
        return out;
    };
    let Some(root) = parse_json(&raw) else {
        out.error = Some("Could not parse ~/.codex/auth.json".to_string());
        return out;
    };

    let tokens = root.get("tokens");
    let mut access_token = tokens
        .and_then(|t| t.get("access_token"))
        .and_then(|v| v.as_str())
        .or_else(|| root.get("access_token").and_then(|v| v.as_str()))
        .unwrap_or("")
        .to_string();
    let refresh_token = tokens
        .and_then(|t| t.get("refresh_token"))
        .and_then(|v| v.as_str())
        .or_else(|| root.get("refresh_token").and_then(|v| v.as_str()))
        .unwrap_or("")
        .to_string();
    let account_id = tokens
        .and_then(|t| t.get("account_id"))
        .and_then(|v| v.as_str())
        .or_else(|| root.get("account_id").and_then(|v| v.as_str()))
        .unwrap_or("")
        .to_string();

    if access_token.is_empty() {
        out.error = Some("No OAuth token in ~/.codex/auth.json · run `codex login`".to_string());
        return out;
    }

    let mut resp = query_codex_usage(&access_token, &account_id);
    if matches!(resp.as_ref().map(|r| r.status), Ok(401)) && !refresh_token.is_empty() {
        if let Some((new_access, new_refresh)) = refresh_codex_token(&refresh_token) {
            // Persist rotated OAuth tokens immediately so single-use refresh tokens are never lost!
            persist_refreshed_codex_auth(&path, &raw, &access_token, &new_access, &refresh_token, new_refresh.as_deref());
            access_token = new_access;
            resp = query_codex_usage(&access_token, &account_id);
        }
    }

    let http = match resp {
        Ok(r) => r,
        Err(e) => {
            out.error = Some(e);
            return out;
        }
    };

    if http.status == 401 || http.status == 403 {
        out.error = Some("Session expired · run `codex login` to refresh".to_string());
        return out;
    }
    if http.status == 429 {
        out.error = Some("Rate-limited (429) · wait a minute & refresh".to_string());
        return out;
    }
    if http.status < 200 || http.status >= 300 {
        out.error = Some(format!("OpenAI usage HTTP {}", http.status));
        return out;
    }

    let Some(json) = parse_json(&http.body) else {
        out.error = Some("Unexpected response from ChatGPT usage API".to_string());
        return out;
    };

    out.connected = true;
    let plan = json
        .get("plan_type")
        .and_then(|v| v.as_str())
        .unwrap_or("ChatGPT");
    out.plan_badge = capitalize_plan(plan);
    if let Some(email) = json.get("email").and_then(|v| v.as_str()) {
        out.subtitle = email.to_string();
    }

    // Dynamically inspect primary_window & secondary_window (either may be null/omitted on Pro or promos!)
    if let Some(rl) = json.get("rate_limit") {
        if let Some(w) = rl.get("primary_window").filter(|v| !v.is_null()) {
            if let Some(bar) = parse_codex_window(w, None) {
                out.bars.push(bar);
            }
        }
        if let Some(w) = rl.get("secondary_window").filter(|v| !v.is_null()) {
            if let Some(bar) = parse_codex_window(w, None) {
                out.bars.push(bar);
            }
        }
    }

    // Optional code review or additional model-specific rate limits (dynamically rendered if present!)
    if let Some(cr) = json.get("code_review_rate_limit") {
        if let Some(w) = cr.get("primary_window").filter(|v| !v.is_null()) {
            if let Some(bar) = parse_codex_window(w, Some("Code Review")) {
                out.bars.push(bar);
            }
        }
    }
    if let Some(add_arr) = json.get("additional_rate_limits").and_then(|v| v.as_arr()) {
        for item in add_arr {
            let prefix = item
                .get("limit_name")
                .or_else(|| item.get("metered_feature"))
                .and_then(|v| v.as_str())
                .map(prettify_key);
            if let Some(rl) = item.get("rate_limit") {
                for wk in ["primary_window", "secondary_window"] {
                    if let Some(w) = rl.get(wk).filter(|v| !v.is_null()) {
                        if let Some(bar) = parse_codex_window(w, prefix.as_deref()) {
                            out.bars.push(bar);
                        }
                    }
                }
            }
        }
    }

    // Credits balance if active
    if let Some(cr) = json.get("credits") {
        let has_cr = cr.get("has_credits").and_then(|v| v.as_bool()).unwrap_or(false);
        let unlim = cr.get("unlimited").and_then(|v| v.as_bool()).unwrap_or(false);
        if unlim {
            out.bars.push(QuotaBar {
                label: "Extra Credits".to_string(),
                rem_pct: Some(100.0),
                value_text: "Unlimited".to_string(),
                reset_text: String::new(),
                reset_at_unix: None,
                window_secs: None,
                delta_pct: None,
            });
        } else if has_cr {
            if let Some(bal) = cr.get("balance").and_then(|v| {
                v.as_str()
                    .map(|s| s.to_string())
                    .or_else(|| v.as_f64().map(|n| format!("{n:.2}")))
            }) {
                out.bars.push(QuotaBar {
                    label: "Extra Credits".to_string(),
                    rem_pct: None,
                    value_text: format!("{bal} credits"),
                    reset_text: String::new(),
                    reset_at_unix: None,
                    window_secs: None,
                    delta_pct: None,
                });
            }
        }
    }

    if out.bars.is_empty() {
        let allowed = json
            .get("rate_limit")
            .and_then(|r| r.get("allowed"))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        out.bars.push(QuotaBar {
            label: "Active Caps".to_string(),
            rem_pct: Some(if allowed { 100.0 } else { 0.0 }),
            value_text: if allowed {
                "No active limit".to_string()
            } else {
                "0% left".to_string()
            },
            reset_text: String::new(),
            reset_at_unix: None,
            window_secs: None,
            delta_pct: None,
        });
    }

    out
}

fn parse_codex_window(w: &JsonVal, prefix: Option<&str>) -> Option<QuotaBar> {
    let used = w.get("used_percent").and_then(|v| v.as_f64())? as f32;
    let rem = (100.0 - used).clamp(0.0, 100.0);
    let win_secs = w
        .get("limit_window_seconds")
        .and_then(|v| v.as_f64())
        .map(|n| n as i64)
        .unwrap_or(0);
    let base_lbl = format_window_duration_label(win_secs);
    let label = match prefix {
        Some(p) if !p.is_empty() => format!("{p} · {base_lbl}"),
        _ => base_lbl,
    };

    let now_u = now_unix_secs();
    let (reset_text, reset_at_unix) =
        if let Some(after) = w.get("reset_after_seconds").and_then(|v| v.as_f64()) {
            let secs = after.round() as i64;
            let rst = if secs > 0 {
                Some(now_u.saturating_add(secs as u64))
            } else {
                None
            };
            (format_countdown_secs(secs), rst)
        } else if let Some(epoch) = w.get("reset_at").and_then(|v| v.as_f64()) {
            let ep = epoch.round() as i64;
            let rst = if ep > 0 { Some(ep as u64) } else { None };
            (format_countdown_epoch(ep), rst)
        } else {
            (String::new(), None)
        };

    Some(QuotaBar {
        label,
        rem_pct: Some(rem),
        value_text: format!("{}% left", rem.round() as i32),
        reset_text,
        reset_at_unix,
        window_secs: if win_secs > 0 { Some(win_secs as u64) } else { None },
        delta_pct: None,
    })
}

fn query_codex_usage(access_token: &str, account_id: &str) -> Result<HttpResp, String> {
    let mut headers = format!(
        "Authorization: Bearer {access_token}\r\nAccept: application/json\r\n"
    );
    if !account_id.is_empty() {
        headers.push_str(&format!("ChatGPT-Account-Id: {account_id}\r\n"));
    }
    winhttp_request(
        "GET",
        "chatgpt.com",
        "/backend-api/wham/usage",
        &headers,
        None,
        "lucent-rust/2.2",
    )
}

fn refresh_codex_token(refresh_token: &str) -> Option<(String, Option<String>)> {
    let body = format!(
        "grant_type=refresh_token&client_id=app_EMoamEEZ73f0CkXaXp7hrann&refresh_token={}",
        url_encode(refresh_token)
    );
    let resp = winhttp_request(
        "POST",
        "auth.openai.com",
        "/oauth/token",
        "Content-Type: application/x-www-form-urlencoded\r\nAccept: application/json\r\n",
        Some(body.as_bytes()),
        "lucent-rust/2.2",
    )
    .ok()?;
    if resp.status < 200 || resp.status >= 300 {
        return None;
    }
    let json = parse_json(&resp.body)?;
    let new_access = json.get("access_token").and_then(|v| v.as_str())?.to_string();
    let new_refresh = json
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    Some((new_access, new_refresh))
}

fn json_escape_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Safely and atomically updates `access_token` and rotated `refresh_token` in `~/.codex/auth.json`.
fn persist_refreshed_codex_auth(
    path: &std::path::Path,
    raw_json: &str,
    old_access: &str,
    new_access: &str,
    old_refresh: &str,
    new_refresh: Option<&str>,
) {
    if old_access.is_empty() || new_access.is_empty() {
        return;
    }
    let old_acc_q = json_escape_str(old_access);
    let new_acc_q = json_escape_str(new_access);
    let mut updated = raw_json.replacen(&old_acc_q, &new_acc_q, 1);
    if let Some(nr) = new_refresh {
        if !old_refresh.is_empty() && !nr.is_empty() {
            let old_ref_q = json_escape_str(old_refresh);
            let new_ref_q = json_escape_str(nr);
            updated = updated.replacen(&old_ref_q, &new_ref_q, 1);
        }
    }
    if updated == raw_json {
        return;
    }
    // Verify the full updated document parses as valid JSON with no trailing garbage before writing!
    if parse_json_strict(&updated).is_some() {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, &updated).is_ok() {
            if std::fs::rename(&tmp, path).is_err() {
                let _ = std::fs::write(path, &updated);
                let _ = std::fs::remove_file(&tmp);
            }
        } else {
            let _ = std::fs::write(path, &updated);
        }
    }
}

// ============================================================================
// 2. Antigravity Dynamic Quota Fetcher (`agy usage --json`)
// ============================================================================

fn cache_file() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("lucent-rust").join("ai_cache.txt"))
}

/// Loads last-known quota bars for instant 0 ms stale-while-revalidate rendering on open.
/// Leaves `fetched_at = None` so opening AI Limit Monitor still triggers a live background refresh.
pub fn load_cached_quotas() -> [ProviderQuota; 4] {
    let mut out = [
        ProviderQuota::empty(AiProvider::Codex),
        ProviderQuota::empty(AiProvider::Antigravity),
        ProviderQuota::empty(AiProvider::Claude),
        ProviderQuota::empty(AiProvider::Grok),
    ];
    let Some(path) = cache_file() else {
        return out;
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return out;
    };
    for line in text.lines() {
        let mut parts = line.splitn(3, '|');
        let (Some(pid), Some(plan), Some(bars_s)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let Some(p) = AiProvider::from_id(pid.trim()) else {
            continue;
        };
        let mut bars = Vec::new();
        for b_raw in bars_s.split(';') {
            let mut bp = b_raw.split('~');
            if let (Some(lbl), Some(pct_s), Some(val_s), Some(rst)) =
                (bp.next(), bp.next(), bp.next(), bp.next())
            {
                let rem_pct = if pct_s.trim().is_empty() {
                    None
                } else {
                    pct_s.trim().parse::<f32>().ok().map(|v| v.clamp(0.0, 100.0))
                };
                let reset_at_unix = bp.next().and_then(|s| s.trim().parse::<u64>().ok());
                let window_secs = bp.next().and_then(|s| s.trim().parse::<u64>().ok());
                let lbl_c = lbl.trim();
                if !lbl_c.is_empty() {
                    bars.push(QuotaBar {
                        label: lbl_c.to_string(),
                        rem_pct,
                        value_text: val_s.trim().to_string(),
                        reset_text: rst.trim().to_string(),
                        reset_at_unix,
                        window_secs,
                        delta_pct: None,
                    });
                }
            }
        }
        if !bars.is_empty() {
            let slot = &mut out[p.idx()];
            slot.connected = true;
            slot.plan_badge = plan.trim().to_string();
            slot.bars = bars;
        }
    }
    out
}

/// Atomically persists successful quota bars to `%APPDATA%\lucent-rust\ai_cache.txt` (~250 B).
pub fn save_cached_quotas(quotas: &[ProviderQuota; 4]) {
    let Some(path) = cache_file() else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let clean = |s: &str| s.replace(['|', ';', '~', '\r', '\n'], " ");
    let mut out = String::with_capacity(512);
    for q in quotas {
        if !q.connected || q.bars.is_empty() {
            continue;
        }
        out.push_str(q.provider.id_str());
        out.push('|');
        out.push_str(&clean(&q.plan_badge));
        out.push('|');
        for (i, b) in q.bars.iter().enumerate() {
            if i > 0 {
                out.push(';');
            }
            out.push_str(&clean(&b.label));
            out.push('~');
            if let Some(p) = b.rem_pct {
                out.push_str(&format!("{:.1}", p.clamp(0.0, 100.0)));
            }
            out.push('~');
            out.push_str(&clean(&b.value_text));
            out.push('~');
            out.push_str(&clean(&b.reset_text));
            out.push('~');
            if let Some(ts) = b.reset_at_unix {
                out.push_str(&ts.to_string());
            }
            out.push('~');
            if let Some(ws) = b.window_secs {
                out.push_str(&ws.to_string());
            }
        }
        out.push('\n');
    }
    let tmp = path.with_extension("txt.tmp");
    if std::fs::write(&tmp, &out).is_ok() {
        if std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::write(&path, &out);
            let _ = std::fs::remove_file(&tmp);
        }
    } else {
        let _ = std::fs::write(&path, &out);
    }
}

/// Runs a CLI binary confined to an invisible Win32 Desktop (`CreateDesktopW("LucentHiddenCliDesk")`)
/// with `CREATE_NO_WINDOW`. Because Windows desktop isolation binds the ENTIRE process tree
/// (direct child + every grandchild daemon/MCP server/conhost/node/python) to that hidden desktop,
/// it is kernel-impossible for ANY console or terminal window to EVER flash on your visible screen
/// or steal focus!
fn run_cli_hidden_desktop(
    exe: &str,
    args: &str,
    extra_env: &[(&str, &str)],
    timeout_ms: u64,
) -> Option<Vec<u8>> {
    #[repr(C)]
    struct SecurityAttributes {
        n_length: u32,
        lp_security_descriptor: *mut c_void,
        b_inherit_handle: i32,
    }
    #[repr(C)]
    struct StartupInfoW {
        cb: u32,
        lp_reserved: *mut u16,
        lp_desktop: *mut u16,
        lp_title: *mut u16,
        dw_x: u32,
        dw_y: u32,
        dw_x_size: u32,
        dw_y_size: u32,
        dw_x_count_chars: u32,
        dw_y_count_chars: u32,
        dw_fill_attribute: u32,
        dw_flags: u32,
        w_show_window: u16,
        cb_reserved2: u16,
        lp_reserved2: *mut u8,
        h_std_input: *mut c_void,
        h_std_output: *mut c_void,
        h_std_error: *mut c_void,
    }
    #[repr(C)]
    struct ProcessInformation {
        h_process: *mut c_void,
        h_thread: *mut c_void,
        dw_process_id: u32,
        dw_thread_id: u32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn CreateDesktopW(
            lpszDesktop: *const u16,
            lpszDevice: *const u16,
            pDevmode: *mut c_void,
            dwFlags: u32,
            dwDesiredAccess: u32,
            lpsa: *mut c_void,
        ) -> *mut c_void;
        fn CloseDesktop(hDesktop: *mut c_void) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreatePipe(
            hReadPipe: *mut *mut c_void,
            hWritePipe: *mut *mut c_void,
            lpPipeAttributes: *const SecurityAttributes,
            nSize: u32,
        ) -> i32;
        fn SetHandleInformation(hObject: *mut c_void, dwMask: u32, dwFlags: u32) -> i32;
        fn PeekNamedPipe(
            hNamedPipe: *mut c_void,
            lpBuffer: *mut u8,
            nBufferSize: u32,
            lpBytesRead: *mut u32,
            lpTotalBytesAvail: *mut u32,
            lpBytesLeftThisMessage: *mut u32,
        ) -> i32;
        fn ReadFile(
            hFile: *mut c_void,
            lpBuffer: *mut u8,
            nNumberOfBytesToRead: u32,
            lpNumberOfBytesRead: *mut u32,
            lpOverlapped: *mut c_void,
        ) -> i32;
        fn CreateProcessW(
            lpApplicationName: *const u16,
            lpCommandLine: *mut u16,
            lpProcessAttributes: *mut c_void,
            lpThreadAttributes: *mut c_void,
            bInheritHandles: i32,
            dwCreationFlags: u32,
            lpEnvironment: *mut c_void,
            lpCurrentDirectory: *const u16,
            lpStartupInfo: *mut StartupInfoW,
            lpProcessInformation: *mut ProcessInformation,
        ) -> i32;
        fn WaitForSingleObject(hHandle: *mut c_void, dwMilliseconds: u32) -> u32;
        fn TerminateProcess(hProcess: *mut c_void, uExitCode: u32) -> i32;
        fn CloseHandle(hObject: *mut c_void) -> i32;
    }

    const HANDLE_FLAG_INHERIT: u32 = 1;
    const STARTF_USESHOWWINDOW: u32 = 0x0000_0001;
    const STARTF_USESTDHANDLES: u32 = 0x0000_0100;
    const DESKTOP_ALL_USER: u32 = 0x000F_01FF;
    const WAIT_OBJECT_0: u32 = 0;

    unsafe {
        let mut desk_name: Vec<u16> = "LucentHiddenCliDesk\0".encode_utf16().collect();
        let hdesk = CreateDesktopW(
            desk_name.as_ptr(),
            null(),
            null_mut(),
            0,
            DESKTOP_ALL_USER,
            null_mut(),
        );
        if hdesk.is_null() {
            return None;
        }

        let sa = SecurityAttributes {
            n_length: std::mem::size_of::<SecurityAttributes>() as u32,
            lp_security_descriptor: null_mut(),
            b_inherit_handle: 1,
        };
        let mut out_r: *mut c_void = null_mut();
        let mut out_w: *mut c_void = null_mut();
        if CreatePipe(&mut out_r, &mut out_w, &sa, 65536) == 0 {
            CloseDesktop(hdesk);
            return None;
        }
        let _ = SetHandleInformation(out_r, HANDLE_FLAG_INHERIT, 0);

        let mut si: StartupInfoW = std::mem::zeroed();
        si.cb = std::mem::size_of::<StartupInfoW>() as u32;
        si.lp_desktop = desk_name.as_mut_ptr();
        si.dw_flags = STARTF_USESHOWWINDOW | STARTF_USESTDHANDLES;
        si.w_show_window = 0; // SW_HIDE
        si.h_std_output = out_w;
        si.h_std_error = out_w;

        let mut cmdline: Vec<u16> = format!("\"{}\" {}", exe, args)
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut pi: ProcessInformation = std::mem::zeroed();

        // Inherit our environment + caller overrides (sorted, UTF-16 double-NUL block).
        let mut vars: Vec<(String, String)> = std::env::vars()
            .filter(|(k, _)| !extra_env.iter().any(|(ek, _)| k.eq_ignore_ascii_case(ek)))
            .collect();
        for (k, v) in extra_env {
            vars.push(((*k).to_string(), (*v).to_string()));
        }
        vars.sort_by_key(|(k, _)| k.to_ascii_uppercase());
        let mut env_block: Vec<u16> = Vec::with_capacity(4096);
        for (k, v) in &vars {
            env_block.extend(k.encode_utf16());
            env_block.push(b'=' as u16);
            env_block.extend(v.encode_utf16());
            env_block.push(0);
        }
        env_block.push(0);
        const CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;

        let created = CreateProcessW(
            null(),
            cmdline.as_mut_ptr(),
            null_mut(),
            null_mut(),
            1,
            CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
            env_block.as_mut_ptr() as *mut c_void,
            null(),
            &mut si,
            &mut pi,
        ) != 0;

        CloseHandle(out_w);
        if !created {
            CloseHandle(out_r);
            CloseDesktop(hdesk);
            return None;
        }
        CloseHandle(pi.h_thread);

        let mut collected = Vec::with_capacity(8192);
        let mut chunk = [0u8; 4096];
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);

        let drain_out = |pipe: *mut c_void, dst: &mut Vec<u8>, scratch: &mut [u8]| {
            let mut avail: u32 = 0;
            while PeekNamedPipe(pipe, null_mut(), 0, null_mut(), &mut avail, null_mut()) != 0
                && avail > 0
            {
                let to_read = (avail as usize).min(scratch.len()) as u32;
                let mut got: u32 = 0;
                if ReadFile(pipe, scratch.as_mut_ptr(), to_read, &mut got, null_mut()) == 0
                    || got == 0
                {
                    break;
                }
                if dst.len() < 512 * 1024 {
                    dst.extend_from_slice(&scratch[..got as usize]);
                }
            }
        };

        loop {
            drain_out(out_r, &mut collected, &mut chunk);
            if WaitForSingleObject(pi.h_process, 20) == WAIT_OBJECT_0 {
                std::thread::sleep(Duration::from_millis(15));
                drain_out(out_r, &mut collected, &mut chunk);
                break;
            }
            if Instant::now() >= deadline {
                let _ = TerminateProcess(pi.h_process, 1);
                break;
            }
        }

        CloseHandle(pi.h_process);
        CloseHandle(out_r);
        CloseDesktop(hdesk);
        Some(collected)
    }
}

fn fetch_antigravity() -> ProviderQuota {
    let mut out = ProviderQuota::empty(AiProvider::Antigravity);
    out.fetched_at = Some(Instant::now());

    let Some(agy_bin) = find_exe_fast_ui(&["agy.exe", "agy.cmd", "agy.bat"])
        .or_else(|| find_exe_on_path(&["agy.exe", "agy.cmd", "agy.bat"]))
    else {
        out.error = Some("Antigravity CLI not installed · click Install".to_string());
        return out;
    };

    // ROOT CAUSE of the rare terminal flash (verified with a live window/process spy):
    // when agy's throttled update check (`~/.gemini/antigravity-cli/last_check.timestamp`)
    // is stale (~10+ min), `agy usage` spawns `agy --bg-updater`, which opens a NEW console.
    // On Windows 11 the Default Terminal handoff COM-activates Windows Terminal on the user's
    // visible desktop (escaping any hidden desktop) and it steals focus for ~300 ms.
    // agy's own `AGY_CLI_DISABLE_AUTO_UPDATE=true` skips that updater for THIS call only;
    // the user's normal agy / Antigravity sessions still auto-update as usual.
    const AGY_ENV: [(&str, &str); 1] = [("AGY_CLI_DISABLE_AUTO_UPDATE", "true")];
    let raw_bytes = if let Some(bytes) =
        run_cli_hidden_desktop(&agy_bin.to_string_lossy(), "usage --json", &AGY_ENV, 20_000)
    {
        bytes
    } else {
        let Ok(res) = Command::new(&agy_bin)
            .args(["usage", "--json"])
            .env(AGY_ENV[0].0, AGY_ENV[0].1)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        else {
            out.error = Some("Failed to run `agy usage --json`".to_string());
            return out;
        };
        if res.stdout.is_empty() {
            res.stderr
        } else {
            res.stdout
        }
    };

    let stdout = String::from_utf8_lossy(&raw_bytes);
    let stderr = stdout.as_ref();
    let json_text = stdout
        .find('{')
        .map(|i| &stdout[i..])
        .unwrap_or(stdout.trim());

    let Some(root) = parse_json(json_text) else {
        let msg = if !stderr.trim().is_empty() {
            stderr.lines().next().unwrap_or("Not signed in").trim().to_string()
        } else {
            "Sign in with `agy login` to read Antigravity quotas".to_string()
        };
        out.error = Some(msg.chars().take(72).collect());
        return out;
    };

    let groups = root
        .get("command")
        .and_then(|c| c.get("data"))
        .and_then(|d| d.get("groups"))
        .or_else(|| root.get("data").and_then(|d| d.get("groups")))
        .or_else(|| root.get("groups"))
        .and_then(|v| v.as_arr());

    let Some(groups) = groups else {
        out.error = Some("No quota pools returned · run `agy login`".to_string());
        return out;
    };

    out.connected = true;
    out.plan_badge = root
        .get("command")
        .and_then(|c| c.get("data"))
        .and_then(|d| d.get("tier").or_else(|| d.get("plan")))
        .and_then(|v| v.as_str())
        .map(capitalize_plan)
        .unwrap_or_else(|| "Antigravity".to_string());

    for g in groups {
        // Prefer crisp `name` (e.g. "Gemini Models", "Claude and GPT models"), NOT long `description`!
        let group_name = g
            .get("name")
            .or_else(|| g.get("id"))
            .or_else(|| g.get("description"))
            .and_then(|v| v.as_str())
            .map(short_ag_group)
            .unwrap_or_else(|| "Model Pool".to_string());

        if let Some(buckets) = g.get("buckets").and_then(|v| v.as_arr()) {
            let multi = buckets.len() > 1;
            let mut group_bars: Vec<(u8, QuotaBar)> = Vec::new();
            for b in buckets {
                let rem_frac = b
                    .get("remaining_fraction")
                    .or_else(|| b.get("remainingFraction"))
                    .and_then(|v| v.as_f64())
                    .unwrap_or(1.0)
                    .clamp(0.0, 1.0);
                let rem_pct = (rem_frac * 100.0) as f32;
                let left_pct = rem_pct.round() as i32;

                let bucket_id = b
                    .get("window")
                    .or_else(|| b.get("id"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let win_tag = prettify_ag_bucket_id(bucket_id);
                let sort_rank = if win_tag == "5h" {
                    0u8
                } else if win_tag == "Daily" {
                    1
                } else if win_tag == "Weekly" {
                    2
                } else {
                    3
                };
                let label = if multi && !win_tag.is_empty() {
                    format!("{group_name} · {win_tag}")
                } else {
                    group_name.clone()
                };

                let reset_raw = b
                    .get("reset_time")
                    .or_else(|| b.get("resetTime"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let (reset_text, reset_at_unix) =
                    if reset_raw.starts_with("1970-01-01") || reset_raw.is_empty() {
                        (
                            if left_pct >= 100 {
                                "Full · Ready".to_string()
                            } else {
                                String::new()
                            },
                            None,
                        )
                    } else if let Some(ep) = parse_iso8601_epoch(reset_raw) {
                        (
                            format_countdown_epoch(ep),
                            if ep > 0 { Some(ep as u64) } else { None },
                        )
                    } else {
                        (String::new(), None)
                    };
                let win_secs = if win_tag == "5h" {
                    Some(5 * 3600)
                } else if win_tag == "Daily" {
                    Some(24 * 3600)
                } else if win_tag == "Weekly" {
                    Some(7 * 86_400)
                } else {
                    None
                };
                group_bars.push((
                    sort_rank,
                    QuotaBar {
                        label,
                        rem_pct: Some(rem_pct),
                        value_text: format!("{left_pct}% left"),
                        reset_text,
                        reset_at_unix,
                        window_secs: win_secs,
                        delta_pct: None,
                    },
                ));
            }
            group_bars.sort_by_key(|(rank, _)| *rank);
            for (_, bar) in group_bars {
                out.bars.push(bar);
            }
        }
    }

    if out.bars.is_empty() {
        out.bars.push(QuotaBar {
            label: "Active Quota".to_string(),
            rem_pct: Some(100.0),
            value_text: "100% left".to_string(),
            reset_text: "Ready".to_string(),
            reset_at_unix: None,
            window_secs: None,
            delta_pct: None,
        });
    }

    out
}

fn short_ag_group(s: &str) -> String {
    let mut clean = s.trim().to_string();
    // Make Google's pool names super crisp and scannable
    if clean.eq_ignore_ascii_case("Gemini Models") {
        return "Gemini".to_string();
    }
    if clean.eq_ignore_ascii_case("Claude and GPT models") {
        return "Claude & GPT".to_string();
    }
    if let Some(stripped) = clean.strip_suffix(" Models") {
        clean = stripped.trim().to_string();
    } else if let Some(stripped) = clean.strip_suffix(" models") {
        clean = stripped.trim().to_string();
    }
    clean = clean.replace(" and ", " & ");
    if clean.chars().count() <= 18 {
        clean
    } else {
        clean.chars().take(17).collect::<String>() + "…"
    }
}

fn prettify_ag_bucket_id(id: &str) -> String {
    let low = id.to_ascii_lowercase();
    if low.contains("5h") || low.contains("five_hour") || low.contains("session") {
        "5h".to_string()
    } else if low.contains("week") || low.contains("7d") || low.contains("seven_day") {
        "Weekly".to_string()
    } else if low.contains("day") || low.contains("24h") {
        "Daily".to_string()
    } else if id.is_empty() {
        String::new()
    } else {
        prettify_key(id)
    }
}

// ============================================================================
// 3. Claude Dynamic Quota Fetcher (`api.anthropic.com/api/oauth/usage`)
// ============================================================================

fn fetch_claude() -> ProviderQuota {
    let mut out = ProviderQuota::empty(AiProvider::Claude);
    out.fetched_at = Some(Instant::now());

    let Some(path) = claude_creds_path() else {
        out.error = Some("Sign in with `claude login` to connect".to_string());
        return out;
    };
    let Ok(raw) = std::fs::read_to_string(&path) else {
        out.error = Some(if cli_installed(AiProvider::Claude) {
            "Not signed in · click Login".to_string()
        } else {
            "Claude CLI not installed · click Install".to_string()
        });
        return out;
    };
    let Some(creds) = parse_json(&raw) else {
        out.error = Some("Could not parse Claude credentials".to_string());
        return out;
    };

    let oauth = creds.get("claudeAiOauth");
    let token = oauth
        .and_then(|o| o.get("accessToken"))
        .and_then(|v| v.as_str())
        .or_else(|| creds.get("accessToken").and_then(|v| v.as_str()))
        .unwrap_or("");
    if token.is_empty() {
        out.error = Some("No OAuth token in Claude credentials · run `claude login`".to_string());
        return out;
    }

    let sub_type = oauth
        .and_then(|o| o.get("subscriptionType"))
        .and_then(|v| v.as_str())
        .unwrap_or("Claude");

    let headers = format!(
        "Authorization: Bearer {token}\r\nanthropic-beta: oauth-2025-04-20\r\nAccept: application/json\r\nContent-Type: application/json\r\n"
    );
    let http = match winhttp_request(
        "GET",
        "api.anthropic.com",
        "/api/oauth/usage",
        &headers,
        None,
        "claude-code/2.0.0",
    ) {
        Ok(r) => r,
        Err(e) => {
            out.error = Some(e);
            return out;
        }
    };

    if http.status == 401 || http.status == 403 {
        out.error = Some("Claude token expired · run `claude login`".to_string());
        return out;
    }
    if http.status == 429 {
        out.error = Some("Anthropic rate-limit (429) · try again in 1m".to_string());
        return out;
    }
    if http.status < 200 || http.status >= 300 {
        out.error = Some(format!("Claude usage HTTP {}", http.status));
        return out;
    }

    let Some(json) = parse_json(&http.body) else {
        out.error = Some("Unexpected response from Claude usage API".to_string());
        return out;
    };

    out.connected = true;
    out.plan_badge = capitalize_plan(sub_type);

    // Dynamically inspect EVERY non-null quota bucket returned by Anthropic!
    // Adapts automatically to Pro, Max, Ultra, or newly added model caps (Sonnet, Opus, etc.)
    if let Some(entries) = json.as_obj() {
        // Preferred display order first, then any unknown future buckets dynamically!
        let preferred = [
            "five_hour",
            "seven_day",
            "seven_day_sonnet",
            "seven_day_opus",
            "seven_day_haiku",
        ];
        for key in preferred {
            if let Some(val) = json.get(key).filter(|v| !v.is_null()) {
                if let Some(bar) = parse_claude_bucket(key, val) {
                    out.bars.push(bar);
                }
            }
        }
        for (key, val) in entries {
            if preferred.contains(&key.as_str()) || key == "extra_usage" || val.is_null() {
                continue;
            }
            if let Some(bar) = parse_claude_bucket(key, val) {
                out.bars.push(bar);
            }
        }
    }

    // Extra usage credits if enabled
    if let Some(ex) = json.get("extra_usage") {
        if ex.get("is_enabled").and_then(|v| v.as_bool()).unwrap_or(false) {
            let rem = ex
                .get("utilization")
                .and_then(|v| v.as_f64())
                .map(|n| (100.0 - n).clamp(0.0, 100.0) as f32);
            let used = ex.get("used_credits").and_then(|v| v.as_f64());
            let limit = ex.get("monthly_limit").and_then(|v| v.as_f64());
            let val_txt = match (used, limit, rem) {
                (Some(u), Some(l), _) => format!("${:.2} / ${:.0}", u / 100.0, l / 100.0),
                (_, _, Some(p)) => format!("{}% left", p.round() as i32),
                _ => "Enabled".to_string(),
            };
            out.bars.push(QuotaBar {
                label: "Extra Usage".to_string(),
                rem_pct: rem,
                value_text: val_txt,
                reset_text: String::new(),
                reset_at_unix: None,
                window_secs: None,
                delta_pct: None,
            });
        }
    }

    if out.bars.is_empty() {
        out.bars.push(QuotaBar {
            label: "Active Caps".to_string(),
            rem_pct: Some(100.0),
            value_text: "No active limit".to_string(),
            reset_text: String::new(),
            reset_at_unix: None,
            window_secs: None,
            delta_pct: None,
        });
    }

    out
}

fn parse_claude_bucket(key: &str, val: &JsonVal) -> Option<QuotaBar> {
    let util = val.get("utilization").and_then(|v| v.as_f64())? as f32;
    let rem = (100.0 - util).clamp(0.0, 100.0);
    let label = match key {
        "five_hour" => "5h Session".to_string(),
        "seven_day" => "Weekly (All)".to_string(),
        "seven_day_sonnet" => "Weekly · Sonnet".to_string(),
        "seven_day_opus" => "Weekly · Opus".to_string(),
        "seven_day_haiku" => "Weekly · Haiku".to_string(),
        other => prettify_key(other),
    };
    let ep = val
        .get("resets_at")
        .and_then(|v| v.as_str())
        .and_then(parse_iso8601_epoch);
    let reset_text = ep.map(format_countdown_epoch).unwrap_or_default();
    let win_secs = if key == "five_hour" {
        Some(5 * 3600)
    } else if key.starts_with("seven_day") {
        Some(7 * 86_400)
    } else {
        None
    };

    Some(QuotaBar {
        label,
        rem_pct: Some(rem),
        value_text: format!("{}% left", rem.round() as i32),
        reset_text,
        reset_at_unix: ep.filter(|&e| e > 0).map(|e| e as u64),
        window_secs: win_secs,
        delta_pct: None,
    })
}

// ============================================================================
// 4. Grok / xAI Dynamic Billing & Credit Fetcher (xAI Management API)
// ============================================================================

fn fetch_grok(cfg: &AiMonitorConfig) -> ProviderQuota {
    let mut out = ProviderQuota::empty(AiProvider::Grok);
    out.fetched_at = Some(Instant::now());

    let team_id = if !cfg.xai_team_id.trim().is_empty() {
        cfg.xai_team_id.trim().to_string()
    } else {
        std::env::var("XAI_TEAM_ID").unwrap_or_default().trim().to_string()
    };
    let mgmt_key = if !cfg.xai_mgmt_key.trim().is_empty() {
        cfg.xai_mgmt_key.trim().to_string()
    } else {
        std::env::var("XAI_MANAGEMENT_KEY").unwrap_or_default().trim().to_string()
    };

    if team_id.is_empty() || mgmt_key.is_empty() {
        out.error = Some("Add xAI Team ID & Management Key in Setup (⚙)".to_string());
        return out;
    }

    let encoded_team = url_encode(&team_id);
    let path = format!("/v1/billing/teams/{encoded_team}/prepaid/balance");
    let headers = format!(
        "Authorization: Bearer {mgmt_key}\r\nAccept: application/json\r\n"
    );
    let http = match winhttp_request(
        "GET",
        "management-api.x.ai",
        &path,
        &headers,
        None,
        "lucent-rust/2.2",
    ) {
        Ok(r) => r,
        Err(e) => {
            out.error = Some(e);
            return out;
        }
    };

    if http.status == 401 || http.status == 403 {
        out.error = Some("Invalid xAI Management Key or Team ID".to_string());
        return out;
    }
    if http.status < 200 || http.status >= 300 {
        out.error = Some(format!("xAI Management API HTTP {}", http.status));
        return out;
    }

    let Some(json) = parse_json(&http.body) else {
        out.error = Some("Unexpected response from xAI API".to_string());
        return out;
    };

    out.connected = true;
    out.plan_badge = "xAI API".to_string();

    // xAI represents prepaid balance in cents (often negative ledger convention for credit remaining)
    let raw_total = json
        .get("total")
        .and_then(|t| t.get("val"))
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let remaining_cents = if raw_total < 0.0 { -raw_total } else { raw_total };
    let remaining_usd = remaining_cents / 100.0;

    let mut topped_up_cents = 0.0f64;
    let mut spent_cents = 0.0f64;
    if let Some(changes) = json.get("changes").and_then(|v| v.as_arr()) {
        for ch in changes {
            let amt = ch
                .get("amount")
                .and_then(|a| a.get("val"))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let kind = ch.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if kind.contains("top_up") || kind.contains("credit") || amt < 0.0 {
                topped_up_cents += amt.abs();
            } else if amt > 0.0 {
                spent_cents += amt;
            }
        }
    }

    let rem_pct = if topped_up_cents > 0.5 {
        Some(((remaining_cents / topped_up_cents).clamp(0.0, 1.0) * 100.0) as f32)
    } else {
        None
    };

    out.bars.push(QuotaBar {
        label: "Prepaid Balance".to_string(),
        rem_pct,
        value_text: format!("${remaining_usd:.2} left"),
        reset_text: if spent_cents > 0.5 {
            format!("${:.2} spent", spent_cents / 100.0)
        } else {
            String::new()
        },
        reset_at_unix: None,
        window_secs: None,
        delta_pct: None,
    });

    out
}

// ============================================================================
// Dynamic Formatting Helpers (Window Labels, ISO-8601 & Countdown Math)
// ============================================================================

fn format_window_duration_label(secs: i64) -> String {
    if secs <= 0 {
        return "Session".to_string();
    }
    if (secs - 18_000).abs() <= 600 {
        return "5h Session".to_string();
    }
    if (secs - 604_800).abs() <= 3600 {
        return "Weekly".to_string();
    }
    if (secs - 86_400).abs() <= 1800 {
        return "Daily".to_string();
    }
    if secs >= 86_400 && secs % 86_400 == 0 {
        format!("{}d Limit", secs / 86_400)
    } else if secs >= 3600 {
        format!("{}h Limit", (secs + 1800) / 3600)
    } else {
        format!("{}m Limit", (secs + 30) / 60)
    }
}

fn format_countdown_epoch(target_epoch: i64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    format_countdown_secs(target_epoch - now)
}

fn format_countdown_secs(rem: i64) -> String {
    if rem <= 0 {
        return "Resetting now".to_string();
    }
    if rem < 60 {
        return "Resets <1m".to_string();
    }
    let mins = rem / 60;
    if mins < 60 {
        return format!("Resets in {mins}m");
    }
    let hours = mins / 60;
    let rem_m = mins % 60;
    if hours < 24 {
        return format!("Resets in {hours}h {rem_m}m");
    }
    let days = hours / 24;
    let rem_h = hours % 24;
    format!("Resets in {days}d {rem_h}h")
}

/// Parses ISO-8601 UTC / offset timestamps (`2026-12-15T18:00:00Z` or `...+00:00`) into Unix epoch secs.
fn parse_iso8601_epoch(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() < 19 {
        return None;
    }
    let y: i64 = s.get(0..4)?.parse().ok()?;
    let mo: u32 = s.get(5..7)?.parse().ok()?;
    let d: u32 = s.get(8..10)?.parse().ok()?;
    let hh: i64 = s.get(11..13)?.parse().ok()?;
    let mm: i64 = s.get(14..16)?.parse().ok()?;
    let ss: i64 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&mo)
        || !(1..=31).contains(&d)
        || !(0..=23).contains(&hh)
        || !(0..=59).contains(&mm)
        || !(0..=60).contains(&ss)
    {
        return None;
    }

    // Howard Hinnant's civil-to-days formula
    let y_adj = y - if mo <= 2 { 1 } else { 0 };
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = (y_adj - era * 400) as u64;
    let m64 = mo as u64;
    let d64 = d as u64;
    let doy = (153 * (if m64 > 2 { m64 - 3 } else { m64 + 9 }) + 2) / 5 + d64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    let mut epoch = days * 86_400 + hh * 3600 + mm * 60 + ss;

    // Handle optional timezone offset (+HH:MM or -HH:MM) after fractional seconds
    let rest = s.get(19..).unwrap_or("");
    if let Some(pos) = rest.find(['+', '-']) {
        let sign = if rest.as_bytes()[pos] == b'+' { 1i64 } else { -1i64 };
        let tz = rest.get(pos + 1..).unwrap_or("");
        if let (Some(h_s), Some(m_s)) = (tz.get(0..2), tz.get(3..5)) {
            if let (Ok(oh), Ok(om)) = (h_s.parse::<i64>(), m_s.parse::<i64>()) {
                epoch -= sign * (oh * 3600 + om * 60);
            }
        }
    }
    Some(epoch)
}

fn capitalize_plan(s: &str) -> String {
    let clean = s.trim();
    if clean.is_empty() {
        return "Active".to_string();
    }
    let mut chars = clean.chars();
    match chars.next() {
        Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
        None => "Active".to_string(),
    }
}

fn prettify_key(s: &str) -> String {
    s.split(['_', '-'])
        .filter(|w| !w.is_empty())
        .map(capitalize_plan)
        .collect::<Vec<_>>()
        .join(" ")
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

// ============================================================================
// On-Demand WinHTTP HTTPS Client (Zero External Crates, RAII Handles)
// ============================================================================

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
type FnWinHttpReceiveResponse = extern "system" fn(HInternet, *mut c_void) -> i32;
type FnWinHttpQueryHeaders =
    extern "system" fn(HInternet, u32, *const u16, *mut c_void, *mut u32, *mut u32) -> i32;
type FnWinHttpReadData = extern "system" fn(HInternet, *mut c_void, u32, *mut u32) -> i32;
type FnWinHttpCloseHandle = extern "system" fn(HInternet) -> i32;

struct WinHttpApi {
    open: FnWinHttpOpen,
    set_timeouts: FnWinHttpSetTimeouts,
    connect: FnWinHttpConnect,
    open_request: FnWinHttpOpenRequest,
    send_request: FnWinHttpSendRequest,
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

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn winhttp() -> Option<&'static WinHttpApi> {
    static API: OnceLock<Option<WinHttpApi>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let dll = wide_z("winhttp.dll");
        let hmod = LoadLibraryW(dll.as_ptr());
        if hmod.is_null() {
            return None;
        }
        Some(WinHttpApi {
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
            receive_response: std::mem::transmute(GetProcAddress(
                hmod,
                b"WinHttpReceiveResponse\0".as_ptr(),
            )?),
            query_headers: std::mem::transmute(GetProcAddress(
                hmod,
                b"WinHttpQueryHeaders\0".as_ptr(),
            )?),
            read_data: std::mem::transmute(GetProcAddress(hmod, b"WinHttpReadData\0".as_ptr())?),
            close_handle: std::mem::transmute(GetProcAddress(
                hmod,
                b"WinHttpCloseHandle\0".as_ptr(),
            )?),
        })
    })
    .as_ref()
}

struct HttpGuard {
    api: &'static WinHttpApi,
    h: HInternet,
}
impl Drop for HttpGuard {
    fn drop(&mut self) {
        if !self.h.is_null() {
            (self.api.close_handle)(self.h);
        }
    }
}

struct HttpResp {
    status: u32,
    body: String,
}

struct SharedSession(HInternet);
unsafe impl Send for SharedSession {}
unsafe impl Sync for SharedSession {}

fn shared_winhttp_session(api: &WinHttpApi) -> Option<HInternet> {
    static SESS: OnceLock<Option<SharedSession>> = OnceLock::new();
    SESS.get_or_init(|| {
        let ua_w = wide_z("lucent-rust/2.3");
        let mut h = (api.open)(
            ua_w.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        );
        if h.is_null() {
            h = (api.open)(
                ua_w.as_ptr(),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                null(),
                null(),
                0,
            );
        }
        if h.is_null() {
            return None;
        }
        (api.set_timeouts)(h, 5000, 6000, 8000, 10_000);
        Some(SharedSession(h))
    })
    .as_ref()
    .map(|s| s.0)
}

fn winhttp_request(
    method: &str,
    host: &str,
    path: &str,
    headers: &str,
    body: Option<&[u8]>,
    user_agent: &str,
) -> Result<HttpResp, String> {
    let api = winhttp().ok_or_else(|| "winhttp.dll unavailable".to_string())?;
    let h_sess = shared_winhttp_session(api).ok_or_else(|| "Network init failed".to_string())?;

    let host_w = wide_z(host);
    let h_conn = (api.connect)(h_sess, host_w.as_ptr(), 443, 0);
    if h_conn.is_null() {
        return Err(format!("Could not connect to {host}"));
    }
    let _g_conn = HttpGuard { api, h: h_conn };

    let method_w = wide_z(method);
    let path_w = wide_z(path);
    let h_req = (api.open_request)(
        h_conn,
        method_w.as_ptr(),
        path_w.as_ptr(),
        null(),
        null(),
        null(),
        WINHTTP_FLAG_SECURE,
    );
    if h_req.is_null() {
        return Err("Request creation failed".to_string());
    }
    let _g_req = HttpGuard { api, h: h_req };

    let full_headers = if user_agent.is_empty() {
        headers.to_string()
    } else {
        format!("User-Agent: {user_agent}\r\n{headers}")
    };
    let hdr_w = wide_z(&full_headers);
    let (body_ptr, body_len) = match body {
        Some(b) if !b.is_empty() => (b.as_ptr() as *const c_void, b.len() as u32),
        _ => (null(), 0),
    };
    if (api.send_request)(
        h_req,
        hdr_w.as_ptr(),
        (hdr_w.len() - 1) as u32,
        body_ptr,
        body_len,
        body_len,
        0,
    ) == 0
    {
        return Err(format!("Offline or blocked reaching {host}"));
    }
    if (api.receive_response)(h_req, null_mut()) == 0 {
        return Err(format!("No response from {host}"));
    }

    let mut status: u32 = 0;
    let mut status_sz = std::mem::size_of::<u32>() as u32;
    let _ = (api.query_headers)(
        h_req,
        WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
        null(),
        &mut status as *mut u32 as *mut c_void,
        &mut status_sz,
        null_mut(),
    );

    let mut raw = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    loop {
        let mut read_n: u32 = 0;
        let ok = (api.read_data)(
            h_req,
            chunk.as_mut_ptr() as *mut c_void,
            chunk.len() as u32,
            &mut read_n,
        );
        if ok == 0 {
            return Err(format!("Connection interrupted reading {host}"));
        }
        if read_n == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..read_n as usize]);
        if raw.len() > 512 * 1024 {
            break;
        }
    }

    Ok(HttpResp {
        status,
        body: String::from_utf8_lossy(&raw).into_owned(),
    })
}

// ============================================================================
// Lightweight Zero-Dependency JSON Parser (~130 lines, safe & panic-free)
// ============================================================================

#[derive(Clone, Debug)]
enum JsonVal {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(Vec<(String, JsonVal)>),
}

impl JsonVal {
    fn is_null(&self) -> bool {
        matches!(self, JsonVal::Null)
    }
    fn as_bool(&self) -> Option<bool> {
        match *self {
            JsonVal::Bool(b) => Some(b),
            _ => None,
        }
    }
    fn as_f64(&self) -> Option<f64> {
        match *self {
            JsonVal::Num(n) => Some(n),
            _ => None,
        }
    }
    fn as_str(&self) -> Option<&str> {
        match self {
            JsonVal::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }
    fn as_arr(&self) -> Option<&[JsonVal]> {
        match self {
            JsonVal::Arr(a) => Some(a.as_slice()),
            _ => None,
        }
    }
    fn as_obj(&self) -> Option<&[(String, JsonVal)]> {
        match self {
            JsonVal::Obj(o) => Some(o.as_slice()),
            _ => None,
        }
    }
    fn get(&self, key: &str) -> Option<&JsonVal> {
        match self {
            JsonVal::Obj(o) => o.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    b: &'a [u8],
    i: usize,
}

fn parse_json(s: &str) -> Option<JsonVal> {
    let clean = s.strip_prefix('\u{FEFF}').unwrap_or(s);
    let mut p = JsonParser {
        b: clean.as_bytes(),
        i: 0,
    };
    p.parse_value(0)
}

fn parse_json_strict(s: &str) -> Option<JsonVal> {
    let clean = s.strip_prefix('\u{FEFF}').unwrap_or(s);
    let mut p = JsonParser {
        b: clean.as_bytes(),
        i: 0,
    };
    let val = p.parse_value(0)?;
    p.skip_ws();
    if p.i == p.b.len() {
        Some(val)
    } else {
        None
    }
}

impl<'a> JsonParser<'a> {
    fn skip_ws(&mut self) {
        while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }

    fn parse_value(&mut self, depth: u32) -> Option<JsonVal> {
        if depth > 32 {
            return None;
        }
        self.skip_ws();
        let &ch = self.b.get(self.i)?;
        match ch {
            b'{' => self.parse_obj(depth + 1),
            b'[' => self.parse_arr(depth + 1),
            b'"' => self.parse_str().map(JsonVal::Str),
            b't' if self.b[self.i..].starts_with(b"true") => {
                self.i += 4;
                Some(JsonVal::Bool(true))
            }
            b'f' if self.b[self.i..].starts_with(b"false") => {
                self.i += 5;
                Some(JsonVal::Bool(false))
            }
            b'n' if self.b[self.i..].starts_with(b"null") => {
                self.i += 4;
                Some(JsonVal::Null)
            }
            b'-' | b'0'..=b'9' => self.parse_num().map(JsonVal::Num),
            _ => None,
        }
    }

    fn parse_str(&mut self) -> Option<String> {
        if *self.b.get(self.i)? != b'"' {
            return None;
        }
        self.i += 1;
        let mut out = String::new();
        while self.i < self.b.len() {
            let c = self.b[self.i];
            self.i += 1;
            if c == b'"' {
                return Some(out);
            }
            if c == b'\\' {
                let esc = *self.b.get(self.i)?;
                self.i += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'u' => {
                        let hex = std::str::from_utf8(self.b.get(self.i..self.i + 4)?).ok()?;
                        self.i += 4;
                        let code = u32::from_str_radix(hex, 16).ok()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            // High surrogate: pair with following \uXXXX low surrogate if present
                            if self.b.get(self.i..self.i + 2) == Some(b"\\u") {
                                if let Some(lo_bytes) = self.b.get(self.i + 2..self.i + 6) {
                                    if let Ok(lo_hex) = std::str::from_utf8(lo_bytes) {
                                        if let Ok(lo) = u32::from_str_radix(lo_hex, 16) {
                                            if (0xDC00..=0xDFFF).contains(&lo) {
                                                self.i += 6;
                                                let cp = 0x10000
                                                    + ((code - 0xD800) << 10)
                                                    + (lo - 0xDC00);
                                                if let Some(ch) = char::from_u32(cp) {
                                                    out.push(ch);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        } else if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                    }
                    other if other < 0x80 => out.push(other as char),
                    _ => return None,
                }
            } else if c < 0x80 {
                out.push(c as char);
            } else {
                // Multi-byte UTF-8 sequence
                let start = self.i - 1;
                while self.i < self.b.len() && (self.b[self.i] & 0xC0) == 0x80 {
                    self.i += 1;
                }
                if let Ok(seg) = std::str::from_utf8(&self.b[start..self.i]) {
                    out.push_str(seg);
                }
            }
        }
        None
    }

    fn parse_num(&mut self) -> Option<f64> {
        let start = self.i;
        if self.b.get(self.i) == Some(&b'-') {
            self.i += 1;
        }
        while self.i < self.b.len()
            && matches!(self.b[self.i], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
        {
            self.i += 1;
        }
        std::str::from_utf8(&self.b[start..self.i]).ok()?.parse::<f64>().ok()
    }

    fn parse_arr(&mut self, depth: u32) -> Option<JsonVal> {
        self.i += 1; // '['
        let mut items = Vec::new();
        loop {
            self.skip_ws();
            if self.b.get(self.i) == Some(&b']') {
                self.i += 1;
                return Some(JsonVal::Arr(items));
            }
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.b.get(self.i) {
                Some(&b',') => self.i += 1,
                Some(&b']') => {
                    self.i += 1;
                    return Some(JsonVal::Arr(items));
                }
                _ => return None,
            }
        }
    }

    fn parse_obj(&mut self, depth: u32) -> Option<JsonVal> {
        self.i += 1; // '{'
        let mut pairs = Vec::new();
        loop {
            self.skip_ws();
            if self.b.get(self.i) == Some(&b'}') {
                self.i += 1;
                return Some(JsonVal::Obj(pairs));
            }
            let key = self.parse_str()?;
            self.skip_ws();
            if *self.b.get(self.i)? != b':' {
                return None;
            }
            self.i += 1;
            let val = self.parse_value(depth)?;
            pairs.push((key, val));
            self.skip_ws();
            match self.b.get(self.i) {
                Some(&b',') => self.i += 1,
                Some(&b'}') => {
                    self.i += 1;
                    return Some(JsonVal::Obj(pairs));
                }
                _ => return None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_codex_and_dynamic_parsers() {
        // 1. Verify dynamic Claude parser adapts if five_hour is absent (e.g. Ultra) or new model buckets appear
        let sample_claude = r#"{
            "five_hour": null,
            "seven_day": {"utilization": 42.5, "resets_at": "2026-12-20T12:00:00+00:00"},
            "seven_day_sonnet": {"utilization": 15.0, "resets_at": "2026-12-20T12:00:00Z"},
            "seven_day_fable": {"utilization": 8.0, "resets_at": "2026-12-20T12:00:00Z"}
        }"#;
        let parsed = parse_json(sample_claude).expect("parse claude json");
        let bar_sd = parse_claude_bucket("seven_day", parsed.get("seven_day").unwrap()).unwrap();
        assert_eq!(bar_sd.label, "Weekly (All)");
        assert_eq!(bar_sd.value_text, "58% left");
        let bar_fable =
            parse_claude_bucket("seven_day_fable", parsed.get("seven_day_fable").unwrap()).unwrap();
        assert_eq!(bar_fable.label, "Seven Day Fable");

        // 2. Verify dynamic Codex window parser handles missing 5h window (e.g. Pro or temporary Plus lift)
        let w_week = parse_json(r#"{"used_percent": 31, "limit_window_seconds": 604800, "reset_after_seconds": 172800}"#).unwrap();
        let bar_w = parse_codex_window(&w_week, None).unwrap();
        assert_eq!(bar_w.label, "Weekly");
        assert_eq!(bar_w.value_text, "69% left");
        assert!(bar_w.reset_text.contains("2d"));

        // Verify smart active-pool dock summary + Display Options + session delta logic
        let mut q = ProviderQuota::empty(AiProvider::Codex);
        q.connected = true;
        q.bars.push(bar_w);
        let mut q_ag = ProviderQuota::empty(AiProvider::Antigravity);
        q_ag.connected = true;
        q_ag.bars = vec![
            QuotaBar {
                label: "Gemini · 5h".to_string(),
                rem_pct: Some(70.0),
                value_text: "70% left".to_string(),
                reset_text: "Resets in 2h".to_string(),
                reset_at_unix: None,
                window_secs: Some(5 * 3600),
                delta_pct: None,
            },
            QuotaBar {
                label: "Gemini · Weekly".to_string(),
                rem_pct: Some(0.0), // Exhausted weekly -> entire Gemini group ignored!
                value_text: "0% left".to_string(),
                reset_text: "Resets in 3d".to_string(),
                reset_at_unix: None,
                window_secs: Some(7 * 86_400),
                delta_pct: None,
            },
            QuotaBar {
                label: "Claude & GPT · 5h".to_string(),
                rem_pct: Some(100.0),
                value_text: "100% left".to_string(),
                reset_text: "Full · Ready".to_string(),
                reset_at_unix: None,
                window_secs: Some(5 * 3600),
                delta_pct: None,
            },
            QuotaBar {
                label: "Claude & GPT · Weekly".to_string(),
                rem_pct: Some(92.0),
                value_text: "92% left".to_string(),
                reset_text: "Resets in 5d".to_string(),
                reset_at_unix: None,
                window_secs: Some(7 * 86_400),
                delta_pct: None,
            },
        ];
        let mut cfg = AiMonitorConfig::default();
        assert!(cfg.show_dock_dot);
        assert!(!cfg.show_delta);
        assert!(!cfg.show_pace);
        cfg.enabled[AiProvider::Codex.idx()] = true;
        cfg.enabled[AiProvider::Antigravity.idx()] = true;
        let mut qs = [
            q,
            q_ag,
            ProviderQuota::empty(AiProvider::Claude),
            ProviderQuota::empty(AiProvider::Grok),
        ];
        // Gemini group is 0% weekly so AGY reports active Claude & GPT (92%), Codex is 69% -> dot = 69 (green, NOT red!)
        let (low, tip) = dock_ai_summary(&cfg, &qs);
        assert_eq!(low, Some(69));
        assert_eq!(tip.as_deref(), Some("AI Limits · Codex 69% · AGY 92%"));

        // If user actively burned Claude & GPT (-8%), dot prioritizes that active pool (92%)!
        qs[AiProvider::Antigravity.idx()].bars[3].delta_pct = Some(-8);
        let (low_active, _) = dock_ai_summary(&cfg, &qs);
        assert_eq!(low_active, Some(92));

        // Turning off Dock Status Dot hides the dot while keeping the hover tooltip!
        cfg.show_dock_dot = false;
        let (low_off, tip_off) = dock_ai_summary(&cfg, &qs);
        assert_eq!(low_off, None);
        assert!(tip_off.is_some());
        cfg.show_dock_dot = true;

        // Collapsing Antigravity excludes it completely from the dot
        cfg.collapsed[AiProvider::Antigravity.idx()] = true;
        let (low_col, tip_col) = dock_ai_summary(&cfg, &qs);
        assert_eq!(low_col, Some(69));
        assert_eq!(tip_col.as_deref(), Some("AI Limits · Codex 69%"));

        // If every active pool is 0%, dot hides (None -> no stuck red dot!)
        qs[AiProvider::Codex.idx()].bars[0].rem_pct = Some(0.0);
        let (low_zero, _) = dock_ai_summary(&cfg, &qs);
        assert_eq!(low_zero, None);

        // Cumulative session delta preservation & reset
        let mut prev_q = ProviderQuota::empty(AiProvider::Codex);
        prev_q.connected = true;
        prev_q.bars.push(QuotaBar {
            label: "5h Session".to_string(),
            rem_pct: Some(90.0),
            value_text: "90% left".to_string(),
            reset_text: String::new(),
            reset_at_unix: None,
            window_secs: Some(5 * 3600),
            delta_pct: Some(-4),
        });
        let mut next_same = prev_q.clone();
        next_same.bars[0].delta_pct = None;
        apply_session_deltas(&prev_q, &mut next_same);
        assert_eq!(next_same.bars[0].delta_pct, Some(-4));
        let mut next_drop = prev_q.clone();
        next_drop.bars[0].rem_pct = Some(84.0);
        next_drop.bars[0].delta_pct = None;
        apply_session_deltas(&prev_q, &mut next_drop);
        assert_eq!(next_drop.bars[0].delta_pct, Some(-10));

        // 3. Live Codex + Antigravity verification (sanitized metadata only!)
        let q = fetch_codex();
        eprintln!(
            "LIVE_CODEX connected={} plan={} bars={} err={:?}",
            q.connected,
            q.plan_badge,
            q.bars.len(),
            q.error
        );
        for b in &q.bars {
            eprintln!("  BAR: {} | {} | {}", b.label, b.value_text, b.reset_text);
        }
        let qa = fetch_antigravity();
        eprintln!(
            "LIVE_AGY connected={} plan={} bars={} err={:?}",
            qa.connected,
            qa.plan_badge,
            qa.bars.len(),
            qa.error
        );
        for b in &qa.bars {
            eprintln!("  BAR: {} | {} | {}", b.label, b.value_text, b.reset_text);
        }
    }
}
