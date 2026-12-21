//! Decode Explorer's cached notification-area PNGs on-demand when the tray opens.
//! Loads `gdiplus.dll` dynamically and unloads it on drop so GDI+ consumes 0 B at idle.

use super::{wide, IconRgba};
use std::ffi::c_void;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::Graphics::GdiPlus::{
    BitmapData, GdiplusStartupInput, GpBitmap, ImageLockModeRead, Rect,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY, RRF_RT_REG_BINARY};
use windows_sys::Win32::UI::Shell::SHCreateMemStream;

// PixelFormat32bppPARGB from GdiplusPixelFormats.h (premultiplied BGRA on Windows).
const PREMULTIPLIED_BGRA: i32 = 0x000e_200b;
const MAX_SNAPSHOT_BYTES: u32 = 256 * 1024;
const MAX_DIMENSION: u32 = 512;

type FnGdiplusStartup =
    unsafe extern "system" fn(*mut usize, *const GdiplusStartupInput, *mut c_void) -> i32;
type FnGdiplusShutdown = unsafe extern "system" fn(usize);
type FnGdipCreateBitmapFromStream =
    unsafe extern "system" fn(*mut c_void, *mut *mut GpBitmap) -> i32;
type FnGdipBitmapLockBits =
    unsafe extern "system" fn(*mut GpBitmap, *const Rect, u32, i32, *mut BitmapData) -> i32;
type FnGdipBitmapUnlockBits = unsafe extern "system" fn(*mut GpBitmap, *mut BitmapData) -> i32;
type FnGdipDisposeImage = unsafe extern "system" fn(*mut c_void) -> i32;

pub(super) struct Decoder {
    module: HMODULE,
    token: usize,
    shutdown: FnGdiplusShutdown,
    create_from_stream: FnGdipCreateBitmapFromStream,
    lock_bits: FnGdipBitmapLockBits,
    unlock_bits: FnGdipBitmapUnlockBits,
    dispose_image: FnGdipDisposeImage,
}

impl Decoder {
    pub(super) fn new() -> Option<Self> {
        unsafe {
            let dll = wide("gdiplus.dll");
            let module = LoadLibraryW(dll.as_ptr());
            if module.is_null() {
                return None;
            }
            let startup: Option<FnGdiplusStartup> =
                GetProcAddress(module, b"GdiplusStartup\0".as_ptr()).map(|p| std::mem::transmute(p));
            let shutdown: Option<FnGdiplusShutdown> =
                GetProcAddress(module, b"GdiplusShutdown\0".as_ptr()).map(|p| std::mem::transmute(p));
            let create_from_stream: Option<FnGdipCreateBitmapFromStream> =
                GetProcAddress(module, b"GdipCreateBitmapFromStream\0".as_ptr())
                    .map(|p| std::mem::transmute(p));
            let lock_bits: Option<FnGdipBitmapLockBits> =
                GetProcAddress(module, b"GdipBitmapLockBits\0".as_ptr())
                    .map(|p| std::mem::transmute(p));
            let unlock_bits: Option<FnGdipBitmapUnlockBits> =
                GetProcAddress(module, b"GdipBitmapUnlockBits\0".as_ptr())
                    .map(|p| std::mem::transmute(p));
            let dispose_image: Option<FnGdipDisposeImage> =
                GetProcAddress(module, b"GdipDisposeImage\0".as_ptr())
                    .map(|p| std::mem::transmute(p));

            let (
                Some(startup),
                Some(shutdown),
                Some(create_from_stream),
                Some(lock_bits),
                Some(unlock_bits),
                Some(dispose_image),
            ) = (
                startup,
                shutdown,
                create_from_stream,
                lock_bits,
                unlock_bits,
                dispose_image,
            )
            else {
                FreeLibrary(module);
                return None;
            };

            let input = GdiplusStartupInput {
                GdiplusVersion: 1,
                DebugEventCallback: 0,
                SuppressBackgroundThread: 0,
                SuppressExternalCodecs: 1,
            };
            let mut token = 0;
            if startup(&mut token, &input, null_mut()) != 0 {
                FreeLibrary(module);
                return None;
            }
            Some(Self {
                module,
                token,
                shutdown,
                create_from_stream,
                lock_bits,
                unlock_bits,
                dispose_image,
            })
        }
    }

    pub(super) fn read_snapshot(&self, root: HKEY, subkey: *const u16) -> Option<IconRgba> {
        let value = wide("IconSnapshot");
        let read = |data, size: &mut u32| unsafe {
            RegGetValueW(
                root,
                subkey,
                value.as_ptr(),
                RRF_RT_REG_BINARY,
                null_mut(),
                data,
                size,
            )
        };
        let mut size = 0;
        if read(null_mut(), &mut size) != 0 || !(24..=MAX_SNAPSHOT_BYTES).contains(&size) {
            return None;
        }
        let mut bytes = vec![0; size as usize];
        if read(bytes.as_mut_ptr().cast(), &mut size) != 0 {
            return None;
        }
        bytes.truncate(size as usize);
        self.decode(&bytes)
    }

    fn decode(&self, bytes: &[u8]) -> Option<IconRgba> {
        let (w, h) = png_size(bytes)?;
        unsafe {
            let stream = SHCreateMemStream(bytes.as_ptr(), bytes.len() as u32);
            if stream.is_null() {
                return None;
            }
            let mut bitmap = null_mut();
            let result =
                if (self.create_from_stream)(stream, &mut bitmap) == 0 && !bitmap.is_null() {
                    let icon = self.read_pixels(bitmap, w, h);
                    (self.dispose_image)(bitmap.cast());
                    icon
                } else {
                    None
                };
            // IUnknown::Release. GDI+ needs the stream alive until the bitmap is disposed.
            let vtbl = *(stream as *const *const usize);
            let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                std::mem::transmute(*vtbl.add(2));
            release(stream);
            result
        }
    }

    unsafe fn read_pixels(&self, bitmap: *mut GpBitmap, w: i32, h: i32) -> Option<IconRgba> {
        let rect = Rect {
            X: 0,
            Y: 0,
            Width: w,
            Height: h,
        };
        let mut pixels: BitmapData = std::mem::zeroed();
        if (self.lock_bits)(
            bitmap,
            &rect,
            ImageLockModeRead as u32,
            PREMULTIPLIED_BGRA,
            &mut pixels,
        ) != 0
        {
            return None;
        }
        let row_len = w as usize * 4;
        let mut bgra = Vec::with_capacity(row_len * h as usize);
        if !pixels.Scan0.is_null()
            && pixels.Width == w as u32
            && pixels.Height == h as u32
            && pixels.Stride.unsigned_abs() as usize >= row_len
        {
            for row in 0..h as isize {
                let start = pixels
                    .Scan0
                    .cast::<u8>()
                    .offset(row * pixels.Stride as isize);
                bgra.extend_from_slice(std::slice::from_raw_parts(start, row_len));
            }
        }
        (self.unlock_bits)(bitmap, &mut pixels);
        bgra.chunks_exact(4)
            .any(|pixel| pixel[3] != 0)
            .then_some(IconRgba { w, h, bgra })
    }
}

/// Returns true if an icon is a plain monochrome-white silhouette (e.g. Telegram's default white
/// Windows 11 tray icon), so Hidden Icons can prefer the app's full-color `.exe` icon instead
/// while preserving status-colored or dark-outlined tray icons (OneDrive, Windows Security, etc.).
pub(super) fn is_monochrome_white_silhouette(icon: &IconRgba) -> bool {
    let mut visible = 0u32;
    let mut white_like = 0u32;
    for px in icon.bgra.chunks_exact(4) {
        let a = px[3] as u32;
        if a < 48 {
            continue;
        }
        visible += 1;
        // Unpremultiply BGRA -> RGB cleanly
        let b = ((px[0] as u32 * 255) / a).min(255);
        let g = ((px[1] as u32 * 255) / a).min(255);
        let r = ((px[2] as u32 * 255) / a).min(255);
        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        if min_c >= 205 && (max_c - min_c) <= 24 {
            white_like += 1;
        }
    }
    visible >= 12 && (white_like * 100 / visible) >= 94
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe {
            (self.shutdown)(self.token);
            FreeLibrary(self.module);
        }
    }
}

fn png_size(bytes: &[u8]) -> Option<(i32, i32)> {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR") {
        return None;
    }
    let w = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
    let h = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
    if !(1..=MAX_DIMENSION).contains(&w) || !(1..=MAX_DIMENSION).contains(&h) {
        return None;
    }
    Some((w as i32, h as i32))
}
