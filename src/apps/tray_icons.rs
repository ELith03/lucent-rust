//! Decode Explorer's cached notification-area PNGs when the tray opens.

use super::{wide, IconRgba};
use std::ffi::c_void;
use std::ptr::null_mut;
use windows_sys::Win32::Graphics::GdiPlus::{
    BitmapData, GdipBitmapLockBits, GdipBitmapUnlockBits, GdipCreateBitmapFromStream,
    GdipDisposeImage, GdiplusShutdown, GdiplusStartup, GdiplusStartupInput, GpBitmap,
    ImageLockModeRead, Rect,
};
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY, RRF_RT_REG_BINARY};
use windows_sys::Win32::UI::Shell::SHCreateMemStream;

// PixelFormat32bppPARGB from GdiplusPixelFormats.h (premultiplied BGRA on Windows).
const PREMULTIPLIED_BGRA: i32 = 0x000e_200b;
const MAX_SNAPSHOT_BYTES: u32 = 256 * 1024;
const MAX_DIMENSION: u32 = 512;

pub(super) struct Decoder(usize);

impl Decoder {
    pub(super) fn new() -> Option<Self> {
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: 0,
            SuppressExternalCodecs: 1,
        };
        let mut token = 0;
        let status = unsafe { GdiplusStartup(&mut token, &input, null_mut()) };
        (status == 0).then(|| Self(token))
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
                if GdipCreateBitmapFromStream(stream, &mut bitmap) == 0 && !bitmap.is_null() {
                    let icon = read_pixels(bitmap, w, h);
                    GdipDisposeImage(bitmap.cast());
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
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { GdiplusShutdown(self.0) }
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

unsafe fn read_pixels(bitmap: *mut GpBitmap, w: i32, h: i32) -> Option<IconRgba> {
    let rect = Rect {
        X: 0,
        Y: 0,
        Width: w,
        Height: h,
    };
    let mut pixels: BitmapData = std::mem::zeroed();
    if GdipBitmapLockBits(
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
    GdipBitmapUnlockBits(bitmap, &mut pixels);
    bgra.chunks_exact(4)
        .any(|pixel| pixel[3] != 0)
        .then_some(IconRgba { w, h, bgra })
}
