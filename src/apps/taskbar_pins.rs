//! One-time import of the current user's Windows taskbar pins.

use super::{resolve_dropped_app, split_exe_and_args, wide};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows_sys::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_BINARY};
use windows_sys::Win32::UI::Shell::{
    SHGetNameFromIDList, SIGDN, SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_NORMALDISPLAY,
};
use windows_sys::Win32::UI::Shell::Common::ITEMIDLIST;

pub(super) fn load() -> Vec<(String, String)> {
    unsafe {
        let hr = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        if hr < 0 && hr != RPC_E_CHANGED_MODE {
            return Vec::new();
        }
        let pins = read_favorites()
            .and_then(|data| {
                let entries = favorites_entries(&data)?;
                let pins: Vec<_> = entries
                    .iter()
                    .filter_map(|entry| shell_pin(entry))
                    .collect();
                (!pins.is_empty() || entries.is_empty()).then_some(pins)
            })
            .unwrap_or_else(shortcut_pins);
        if hr >= 0 {
            CoUninitialize();
        }
        pins
    }
}

fn read_favorites() -> Option<Vec<u8>> {
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Taskband");
    let value = wide("Favorites");
    let read = |buffer, bytes: &mut u32| unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_BINARY,
            null_mut(),
            buffer,
            bytes,
        )
    };
    let mut bytes = 0;
    if read(null_mut(), &mut bytes) != 0 || !(1..=1_048_576).contains(&bytes) {
        return None;
    }
    let mut data = vec![0u8; bytes as usize];
    if read(data.as_mut_ptr().cast(), &mut bytes) != 0 {
        return None;
    }
    data.truncate(bytes as usize);
    Some(data)
}

// Explorer's private Favorites format on Windows 11 stores a tag byte, a
// little-endian byte count, then a shell item ID list. Fall back to .lnk files
// for unknown layouts instead of interpreting an unrecognized record.
fn favorites_entries(mut data: &[u8]) -> Option<Vec<&[u8]>> {
    let mut entries = Vec::new();
    while data != [0xff] {
        let header = data.get(..5)?;
        if header[0] != 0 {
            return None;
        }
        let len = u32::from_le_bytes(header[1..].try_into().ok()?) as usize;
        let (entry, rest) = data[5..].split_at_checked(len)?;
        let mut ids = entry;
        loop {
            let size = u16::from_le_bytes(ids.get(..2)?.try_into().ok()?) as usize;
            match size {
                0 if ids.len() == 2 => break,
                0 | 1 => return None,
                _ => ids = ids.get(size..)?,
            }
        }
        if len == 2 {
            return None;
        }
        entries.push(entry);
        data = rest;
    }
    Some(entries)
}

pub(super) unsafe fn shell_name(entry: *const ITEMIDLIST, kind: SIGDN) -> Option<String> {
    let mut name = null_mut();
    if SHGetNameFromIDList(entry, kind, &mut name) < 0 || name.is_null() {
        return None;
    }
    let mut len = 0;
    while *name.add(len) != 0 {
        len += 1;
    }
    let value = String::from_utf16_lossy(std::slice::from_raw_parts(name, len));
    CoTaskMemFree(name.cast());
    Some(value)
}

unsafe fn shell_pin(entry: &[u8]) -> Option<(String, String)> {
    let entry = entry.as_ptr().cast();
    let target = shell_name(entry, SIGDN_DESKTOPABSOLUTEPARSING)?;
    if Path::new(&target).is_absolute() {
        return resolve_dropped_app(&target);
    }
    let (family, app) = target.split_once('!')?;
    let valid = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    if !valid(family) || !valid(app) {
        return None;
    }
    let label = shell_name(entry, SIGDN_NORMALDISPLAY)?;
    Some((label, format!("shell:AppsFolder\\{target}")))
}

fn shortcut_pins() -> Vec<(String, String)> {
    let Some(dir) = std::env::var_os("APPDATA").map(|path| {
        PathBuf::from(path).join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar")
    }) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<_> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|p| is_shortcut(p))
        .collect();
    paths.sort_unstable();
    paths
        .iter()
        .filter_map(|path| resolve_dropped_app(path.to_str()?))
        .collect()
}

fn is_shortcut(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
}

pub(super) fn matches(existing: &(String, String), imported: &(String, String)) -> bool {
    let (existing_exe, existing_args) = split_exe_and_args(&existing.1);
    let (imported_exe, imported_args) = split_exe_and_args(&imported.1);
    (existing_exe.eq_ignore_ascii_case(imported_exe) && existing_args == imported_args)
        || (existing.0.eq_ignore_ascii_case(&imported.0)
            && (is_shortcut(Path::new(existing_exe))
                || is_shortcut(Path::new(imported_exe))
                || matches_package(existing_exe, imported_exe)))
}

fn matches_package(exe: &str, imported: &str) -> bool {
    let Some((family, _)) = imported
        .strip_prefix("shell:AppsFolder\\")
        .and_then(|uri| uri.split_once('!'))
    else {
        return false;
    };
    if !exe.to_ascii_lowercase().contains("\\windowsapps\\") {
        return false;
    }
    Path::new(exe).ancestors().skip(1).any(|dir| {
        let Some(package_dir) = dir.file_name().and_then(|name| name.to_str()) else {
            return false;
        };
        let Some((package_name, suffix)) = package_dir.split_once('_') else {
            return false;
        };
        suffix.rsplit_once('_').is_some_and(|(_, publisher)| {
            format!("{package_name}_{publisher}").eq_ignore_ascii_case(family)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::favorites_entries;

    #[test]
    fn validates_favorites_record_boundaries() {
        let sample = [0, 5, 0, 0, 0, 3, 0, 42, 0, 0, 0xff];
        assert_eq!(favorites_entries(&sample).unwrap(), [&sample[5..10]]);
        for end in 0..sample.len() {
            assert!(favorites_entries(&sample[..end]).is_none());
        }
        let mut bad_item = sample;
        bad_item[5] = 6;
        assert!(favorites_entries(&bad_item).is_none());
    }
}
