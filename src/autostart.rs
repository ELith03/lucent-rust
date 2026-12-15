use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const TASK_NAME: &str = "LucentRustInstantStart";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const STATUS_CACHE_TTL: Duration = Duration::from_secs(30);

static ENABLED_CACHE: Mutex<Option<(bool, Instant)>> = Mutex::new(None);

fn set_cached_enabled(val: bool) {
    if let Ok(mut g) = ENABLED_CACHE.lock() {
        *g = Some((val, Instant::now()));
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn decode_schtasks_xml(raw: &[u8]) -> String {
    if raw.len() >= 2 && raw[0] == 0xFF && raw[1] == 0xFE {
        let units: Vec<u16> = raw[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else if raw.len() >= 4 && raw[0] == b'<' && raw[1] == 0 {
        let units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(raw).into_owned()
    }
}

pub fn is_enabled() -> bool {
    if let Ok(g) = ENABLED_CACHE.lock() {
        if let Some((cached, at)) = *g {
            if at.elapsed() < STATUS_CACHE_TTL {
                return cached;
            }
        }
    }
    let enabled = match Command::new("schtasks.exe")
        .args(["/Query", "/TN", TASK_NAME, "/XML"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        Ok(output) if output.status.success() => {
            let xml = decode_schtasks_xml(&output.stdout);
            // Task Scheduler omits <Enabled>true</Enabled> (default) and explicitly emits
            // <Enabled>false</Enabled> whenever the task or its logon trigger is disabled.
            !xml.contains("<Enabled>false</Enabled>")
        }
        _ => false,
    };
    set_cached_enabled(enabled);
    enabled
}

pub fn enable() -> Result<(), String> {
    enable_with_elevation(false)
}

pub fn enable_with_elevation(elevated: bool) -> Result<(), String> {
    let exe_path = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let exe_raw = exe_path.to_string_lossy();
    let exe_cmd = if exe_raw.contains(' ') && !exe_raw.starts_with('"') {
        format!("\"{exe_raw}\"")
    } else {
        exe_raw.into_owned()
    };
    let work_dir = exe_path
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    let user_id = std::env::var("USERNAME").unwrap_or_default();
    let user_domain = std::env::var("USERDOMAIN").unwrap_or_default();
    let full_user = if !user_domain.is_empty() && !user_id.is_empty() {
        format!("{user_domain}\\{user_id}")
    } else {
        user_id
    };

    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Instant zero-delay launcher for Lucent Rust Liquid-Glass Dock</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{user}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>{run_level}</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
      <WorkingDirectory>{dir}</WorkingDirectory>
    </Exec>
  </Actions>
</Task>"#,
        user = xml_escape(&full_user),
        exe = xml_escape(&exe_cmd),
        dir = xml_escape(&work_dir),
        run_level = if elevated { "HighestAvailable" } else { "LeastPrivilege" },
    );

    let tmp_xml = std::env::temp_dir().join(format!("lucent_rust_task_{}.xml", std::process::id()));
    let mut bytes = Vec::with_capacity(xml.len() * 2 + 2);
    bytes.extend_from_slice(&[0xFF, 0xFE]);
    for unit in xml.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    std::fs::write(&tmp_xml, &bytes).map_err(|e| format!("write xml: {e}"))?;

    let res = Command::new("schtasks.exe")
        .args([
            "/Create",
            "/TN",
            TASK_NAME,
            "/XML",
            &tmp_xml.to_string_lossy(),
            "/F",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    let _ = std::fs::remove_file(&tmp_xml);
    let output = res.map_err(|e| format!("schtasks: {e}"))?;

    if output.status.success() {
        set_cached_enabled(true);
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

pub fn disable() -> Result<(), String> {
    let output = Command::new("schtasks.exe")
        .args(["/Delete", "/TN", TASK_NAME, "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("schtasks: {e}"))?;
    if output.status.success() {
        set_cached_enabled(false);
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}
