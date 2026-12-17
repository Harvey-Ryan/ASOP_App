//! The mining reader's eyes (Windows only): a GDI copy of the picked area
//! and `Windows.Media.Ocr`.
//!
//! A module with `unsafe` (each call has a `SAFETY:` note), alongside
//! `winsys`, `hotkey_win`, `auth::credman` and `toast`. Everything here runs
//! on the `asop-mining` thread only (see `mining`):
//!
//! - `open` joins the thread to COM's multithreaded apartment
//!   (`CoInitializeEx`, undone when the eyes are dropped), makes the OCR
//!   engine (`OcrEngine::TryCreateFromUserProfileLanguages`, else en-US; none
//!   = `NoOcrLanguage`), and ONE memory DC with ONE 32-bit top-down DIB
//!   section the size of the area.
//! - `grab` copies the area from the screen DC (`GetDC(NULL)`, `BitBlt`
//!   `SRCCOPY`: works for borderless-windowed games; exclusive full screen
//!   may give black) into that DIB and hands out its bits; nothing else on
//!   the screen is read, and nothing is kept between frames but the hash.
//! - `read` makes a `SoftwareBitmap` (BGRA8) from the prepared pixels and
//!   waits for `OcrEngine::RecognizeAsync`. Windows does that work on its own
//!   thread pool. The text never leaves the thread except as a parsed
//!   number.

use crate::mining::{Eyes, EyesMaker, MiningError, ScreenRect};
use std::ptr;
use windows::core::HSTRING;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ, SRCCOPY,
};
use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

/// Makes [`WinEyes`] on the calling thread.
pub(crate) struct WinEyesMaker;

/// Undoes a successful `CoInitializeEx` when dropped (last field of
/// [`WinEyes`], so the OCR engine is released first).
struct Com(bool);

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: paired with this thread's successful CoInitializeEx.
            unsafe { CoUninitialize() };
        }
    }
}

struct WinEyes {
    rect: ScreenRect,
    mem: HDC,
    dib: HBITMAP,
    old: HGDIOBJ,
    bits: *const u8,
    len: usize,
    engine: OcrEngine,
    _com: Com,
}

fn engine() -> Result<OcrEngine, MiningError> {
    if let Ok(e) = OcrEngine::TryCreateFromUserProfileLanguages() {
        return Ok(e);
    }
    let en = Language::CreateLanguage(&HSTRING::from("en-US")).map_err(|_| MiningError::NoOcrLanguage)?;
    OcrEngine::TryCreateFromLanguage(&en).map_err(|_| MiningError::NoOcrLanguage)
}

impl EyesMaker for WinEyesMaker {
    fn open(&self, rect: ScreenRect) -> Result<Box<dyn Eyes>, MiningError> {
        // SAFETY: no reserved pointer; S_OK/S_FALSE (>= 0) must be paired
        // with CoUninitialize, which `Com` does on this thread.
        let com = Com(unsafe { CoInitializeEx(ptr::null(), COINIT_MULTITHREADED as u32) } >= 0);
        let engine = engine()?;
        let (w, h) = (i32::try_from(rect.w).map_err(|_| MiningError::Capture("size".into()))?, i32::try_from(rect.h).map_err(|_| MiningError::Capture("size".into()))?);
        // SAFETY: NULL = a DC compatible with the screen; freed in Drop.
        let mem = unsafe { CreateCompatibleDC(ptr::null_mut()) };
        if mem.is_null() {
            return Err(MiningError::Capture("no memory DC".into()));
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = ptr::null_mut();
        // SAFETY: `bmi` is a valid header; `bits` receives the section's
        // memory, owned by the DIB until DeleteObject in Drop.
        let dib = unsafe { CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0) };
        if dib.is_null() || bits.is_null() {
            // SAFETY: `mem` was created above and is not used again.
            unsafe { DeleteDC(mem) };
            return Err(MiningError::Capture("no bitmap".into()));
        }
        // SAFETY: both handles are live; the old object is put back in Drop.
        let old = unsafe { SelectObject(mem, dib as HGDIOBJ) };
        Ok(Box::new(WinEyes { rect, mem, dib, old, bits: bits as *const u8, len: rect.w as usize * rect.h as usize * 4, engine, _com: com }))
    }
}

impl Drop for WinEyes {
    fn drop(&mut self) {
        // SAFETY: handles made in `open`, released once, in reverse order.
        unsafe {
            SelectObject(self.mem, self.old);
            DeleteObject(self.dib as HGDIOBJ);
            DeleteDC(self.mem);
        }
    }
}

impl Eyes for WinEyes {
    fn grab(&mut self) -> Result<&[u8], MiningError> {
        let r = self.rect;
        // SAFETY: NULL = the whole virtual screen's DC, released below.
        let screen = unsafe { GetDC(ptr::null_mut()) };
        if screen.is_null() {
            return Err(MiningError::Capture("no screen DC".into()));
        }
        // SAFETY: both DCs are live; the destination DIB is exactly w x h.
        let ok = unsafe { BitBlt(self.mem, 0, 0, r.w as i32, r.h as i32, screen, r.x, r.y, SRCCOPY) } != 0;
        // SAFETY: the DC from GetDC above, released once; GdiFlush makes
        // sure the copy is in the DIB's memory before it is read.
        unsafe {
            ReleaseDC(ptr::null_mut(), screen);
            GdiFlush();
        }
        if !ok {
            return Err(MiningError::Capture("BitBlt failed".into()));
        }
        // SAFETY: `bits` points at the DIB section's `len` bytes (32-bit,
        // w x h, no row padding), alive until Drop; only this thread uses it.
        Ok(unsafe { std::slice::from_raw_parts(self.bits, self.len) })
    }

    fn read(&mut self, bgra: &[u8], w: u32, h: u32) -> Result<String, MiningError> {
        let err = |e: windows::core::Error| MiningError::Ocr(format!("0x{:08X}", e.code().0));
        let max = OcrEngine::MaxImageDimension().map_err(err)?;
        if w > max || h > max {
            return Ok(String::new());
        }
        let writer = DataWriter::new().map_err(err)?;
        writer.WriteBytes(bgra).map_err(err)?;
        let buffer = writer.DetachBuffer().map_err(err)?;
        let bmp = SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, w as i32, h as i32).map_err(err)?;
        let result = self.engine.RecognizeAsync(&bmp).map_err(err)?.join().map_err(err)?;
        Ok(result.Text().map_err(err)?.to_string_lossy())
    }

    fn size(&self) -> (u32, u32) {
        (self.rect.w, self.rect.h)
    }
}
