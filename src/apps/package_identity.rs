//! Resolve an installed package executable to the app declared in its manifest.

use super::wide;
use std::ffi::{c_void, OsString};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{BOOL, ERROR_INSUFFICIENT_BUFFER, RPC_E_CHANGED_MODE};
use windows_sys::Win32::Storage::Packaging::Appx::{
    FindPackagesByPackageFamily, GetPackagePathByFullName, PackageFamilyNameFromFullName,
    PACKAGE_FILTER_DIRECT, PACKAGE_FILTER_HEAD,
};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, STGM_READ,
};
use windows_sys::Win32::UI::Shell::SHCreateStreamOnFileEx;

const APPX_FACTORY: GUID = GUID::from_u128(0x5842a140_ff9f_4166_8f5c_62f5b7b0c781);
const IID_APPX_FACTORY: GUID = GUID::from_u128(0xbeb94909_e451_438b_b5a7_d79e767b75d8);

pub(super) fn manifest_app_id(package_exe: &str) -> Option<String> {
    let (package, relative_exe) = package_exe.split_once('\\')?;
    let dir = package_directory(package)?;
    let hr = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
    if hr < 0 && hr != RPC_E_CHANGED_MODE {
        return None;
    }
    let result = unsafe { read_manifest(dir, relative_exe) };
    if hr >= 0 {
        unsafe { CoUninitialize() };
    }
    result
}

fn package_directory(full_name: &str) -> Option<PathBuf> {
    let full_name = wide(full_name);
    let read_path = |name| {
        let mut len = 0;
        unsafe {
            if GetPackagePathByFullName(name, &mut len, null_mut()) != ERROR_INSUFFICIENT_BUFFER {
                return None;
            }
            let mut path = vec![0u16; len as usize];
            if GetPackagePathByFullName(name, &mut len, path.as_mut_ptr()) != 0 || len <= 1 {
                return None;
            }
            Some(PathBuf::from(OsString::from_wide(
                &path[..len as usize - 1],
            )))
        }
    };
    if let Some(dir) =
        read_path(full_name.as_ptr()).filter(|dir| dir.join("AppxManifest.xml").is_file())
    {
        return Some(dir);
    }
    // The saved executable may predate an update. Fall back to a single
    // currently registered main package from the same publisher and family.
    let mut family = [0u16; 65];
    let mut family_len = family.len() as u32;
    unsafe {
        if PackageFamilyNameFromFullName(full_name.as_ptr(), &mut family_len, family.as_mut_ptr())
            != 0
        {
            return None;
        }
        let filters = PACKAGE_FILTER_HEAD | PACKAGE_FILTER_DIRECT;
        let mut count = 0;
        let mut len = 0;
        if FindPackagesByPackageFamily(
            family.as_ptr(),
            filters,
            &mut count,
            null_mut(),
            &mut len,
            null_mut(),
            null_mut(),
        ) != ERROR_INSUFFICIENT_BUFFER
            || count != 1
        {
            return None;
        }
        let mut registered = null_mut();
        let mut buffer = vec![0u16; len as usize];
        if FindPackagesByPackageFamily(
            family.as_ptr(),
            filters,
            &mut count,
            &mut registered,
            &mut len,
            buffer.as_mut_ptr(),
            null_mut(),
        ) != 0
            || count != 1
            || registered.is_null()
        {
            return None;
        }
        read_path(registered)
    }
}

struct ComInterface(*mut c_void);

impl ComInterface {
    unsafe fn receive(call: impl FnOnce(*mut *mut c_void) -> i32) -> Option<Self> {
        let mut interface = null_mut();
        if call(&mut interface) >= 0 && !interface.is_null() {
            Some(Self(interface))
        } else {
            None
        }
    }

    unsafe fn slot(&self, index: usize) -> usize {
        *(*(self.0 as *const *const usize)).add(index)
    }
}

impl Drop for ComInterface {
    fn drop(&mut self) {
        unsafe {
            let release: extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(self.slot(2));
            release(self.0);
        }
    }
}

unsafe fn read_manifest(dir: PathBuf, relative_exe: &str) -> Option<String> {
    let path = dir.join("AppxManifest.xml");
    let path = wide(path.to_str()?);
    let stream = ComInterface::receive(|out| {
        SHCreateStreamOnFileEx(path.as_ptr(), STGM_READ, 0, 0, null_mut(), out)
    })?;
    let factory = ComInterface::receive(|out| {
        CoCreateInstance(
            &APPX_FACTORY,
            null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_APPX_FACTORY,
            out,
        )
    })?;
    let create_manifest: extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> i32 =
        std::mem::transmute(factory.slot(5)); // IAppxFactory::CreateManifestReader
    let manifest = ComInterface::receive(|out| create_manifest(factory.0, stream.0, out))?;
    type GetObject = extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
    let get_apps: GetObject = std::mem::transmute(manifest.slot(10)); // IAppxManifestReader::GetApplications
    let apps = ComInterface::receive(|out| get_apps(manifest.0, out))?;
    let get_current: GetObject = std::mem::transmute(apps.slot(3));
    let has_current: extern "system" fn(*mut c_void, *mut BOOL) -> i32 =
        std::mem::transmute(apps.slot(4));
    let next: extern "system" fn(*mut c_void, *mut BOOL) -> i32 = std::mem::transmute(apps.slot(5));
    let executable_field = wide("Executable");
    let mut available = 0;
    if has_current(apps.0, &mut available) < 0 {
        return None;
    }
    let mut matched = None;
    while available != 0 {
        let app = ComInterface::receive(|out| get_current(apps.0, out))?;
        let get_string: extern "system" fn(*mut c_void, *const u16, *mut *mut u16) -> i32 =
            std::mem::transmute(app.slot(3)); // IAppxManifestApplication::GetStringValue
        let declared_exe = read_string(|out| get_string(app.0, executable_field.as_ptr(), out));
        if declared_exe.is_some_and(|exe| exe.replace('/', "\\").eq_ignore_ascii_case(relative_exe))
        {
            let get_id: extern "system" fn(*mut c_void, *mut *mut u16) -> i32 =
                std::mem::transmute(app.slot(4)); // IAppxManifestApplication::GetAppUserModelId
            let id = read_string(|out| get_id(app.0, out))?;
            if matched
                .as_ref()
                .is_some_and(|previous: &String| !previous.eq_ignore_ascii_case(&id))
            {
                return None; // multiple apps share the executable
            }
            matched = Some(id);
        }
        if next(apps.0, &mut available) < 0 {
            return None;
        }
    }
    matched
}

unsafe fn read_string(call: impl FnOnce(*mut *mut u16) -> i32) -> Option<String> {
    let mut ptr = null_mut();
    if call(&mut ptr) < 0 || ptr.is_null() {
        return None;
    }
    let mut len = 0;
    while *ptr.add(len) != 0 {
        len += 1;
    }
    let value = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
    CoTaskMemFree(ptr.cast());
    Some(value)
}
