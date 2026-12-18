use std::ffi::{CStr, c_void};
use std::{iter, ptr, slice};

use super::{
    ClipboardFormat, ClipboardPayload, ClipboardSensitivity, cf_dib_to_png, lf_to_crlf,
    normalize_to_lf, unwrap_windows_html_format, wrap_windows_html_format,
};

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const GMEM_MOVEABLE: u32 = 0x0002;

#[expect(unsafe_code, reason = "Win32 user32 clipboard bindings")]
#[link(name = "user32")]
unsafe extern "system" {
    fn GetClipboardSequenceNumber() -> u32;
    fn OpenClipboard(hwnd_new_owner: *mut c_void) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn IsClipboardFormatAvailable(format: u32) -> i32;
    fn GetClipboardData(format: u32) -> *mut c_void;
    fn SetClipboardData(format: u32, h_mem: *mut c_void) -> *mut c_void;
    fn RegisterClipboardFormatA(name: *const i8) -> u32;
}

#[expect(unsafe_code, reason = "Win32 kernel32 global memory bindings")]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
    fn GlobalLock(h_mem: *mut c_void) -> *mut c_void;
    fn GlobalUnlock(h_mem: *mut c_void) -> i32;
    fn GlobalFree(h_mem: *mut c_void) -> *mut c_void;
    fn GlobalSize(h_mem: *mut c_void) -> usize;
}

pub(super) fn sequence_number() -> u64 {
    #[expect(unsafe_code, reason = "Call Win32 GetClipboardSequenceNumber")]
    // Safety: Takes no arguments.
    let n = unsafe { GetClipboardSequenceNumber() };
    u64::from(n)
}

fn reg_format(name: &CStr) -> u32 {
    #[expect(unsafe_code, reason = "Call Win32 RegisterClipboardFormatA")]
    // Safety: `name` is a static zero-ended ASCII string.
    unsafe {
        RegisterClipboardFormatA(name.as_ptr())
    }
}

fn format_available(fmt: u32) -> bool {
    if fmt == 0 {
        return false;
    }
    #[expect(unsafe_code, reason = "Call Win32 IsClipboardFormatAvailable")]
    // Safety: Plain clipboard format identifier.
    unsafe {
        IsClipboardFormatAvailable(fmt) != 0
    }
}

fn read_global_bytes(fmt: u32) -> Option<Vec<u8>> {
    if fmt == 0 {
        return None;
    }
    #[expect(unsafe_code, reason = "Call Win32 GetClipboardData")]
    // Safety: Clipboard is open.
    let handle = unsafe { GetClipboardData(fmt) };
    if handle.is_null() {
        return None;
    }
    #[expect(unsafe_code, reason = "Query clipboard handle byte length")]
    // Safety: `handle` came from `GetClipboardData`.
    let byte_len = unsafe { GlobalSize(handle) };
    if byte_len == 0 {
        return None;
    }
    #[expect(unsafe_code, reason = "Lock clipboard global memory handle")]
    // Safety: `handle` is valid while clipboard is open.
    let raw_ptr = unsafe { GlobalLock(handle) }.cast::<u8>();
    let out = if raw_ptr.is_null() {
        None
    } else {
        #[expect(unsafe_code, reason = "Copy bytes from locked clipboard memory")]
        // Safety: `raw_ptr` is valid for `byte_len` bytes while locked.
        let bytes = unsafe { slice::from_raw_parts(raw_ptr, byte_len) };
        Some(bytes.to_vec())
    };
    #[expect(unsafe_code, reason = "Unlock clipboard global memory handle")]
    // Safety: Matches `GlobalLock` above.
    unsafe {
        let _ = GlobalUnlock(handle);
    }
    out
}

fn write_global_bytes(fmt: u32, bytes: &[u8]) -> bool {
    if fmt == 0 || bytes.is_empty() {
        return false;
    }
    #[expect(unsafe_code, reason = "Allocate global memory for clipboard")]
    // Safety: Standard Win32 allocation flags and size.
    let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) };
    if handle.is_null() {
        return false;
    }
    #[expect(unsafe_code, reason = "Lock allocated global memory")]
    // Safety: `handle` came from `GlobalAlloc`.
    let dst = unsafe { GlobalLock(handle) }.cast::<u8>();
    if dst.is_null() {
        #[expect(unsafe_code, reason = "Free unlocked allocation on failure")]
        // Safety: `handle` is not owned by the clipboard.
        unsafe {
            let _ = GlobalFree(handle);
        }
        return false;
    }
    #[expect(unsafe_code, reason = "Copy payload into clipboard allocation")]
    // Safety: `dst` has capacity `bytes.len()` and does not overlap `bytes`.
    unsafe {
        ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
    }
    #[expect(unsafe_code, reason = "Unlock allocated global memory")]
    // Safety: Matches `GlobalLock` above.
    unsafe {
        let _ = GlobalUnlock(handle);
    }
    #[expect(unsafe_code, reason = "Hand allocation ownership to Win32 clipboard")]
    // Safety: Clipboard is open and `handle` is unlocked.
    let set_res = unsafe { SetClipboardData(fmt, handle) };
    if set_res.is_null() {
        #[expect(unsafe_code, reason = "Free allocation rejected by SetClipboardData")]
        // Safety: Clipboard did not take ownership on null return.
        unsafe {
            let _ = GlobalFree(handle);
        }
        return false;
    }
    true
}

pub(super) fn read_clipboard() -> Option<ClipboardPayload> {
    let png_fmt = reg_format(c"PNG");
    let html_fmt = reg_format(c"HTML Format");
    let has_png = format_available(png_fmt);
    let has_dib = format_available(CF_DIB);
    let has_text = format_available(CF_UNICODETEXT);
    let has_html = format_available(html_fmt);
    if !has_png && !has_dib && !has_text && !has_html {
        return None;
    }

    #[expect(unsafe_code, reason = "Open Win32 clipboard for reading")]
    // Safety: Null associates the open clipboard with the current task.
    if unsafe { OpenClipboard(ptr::null_mut()) } == 0 {
        return None;
    }

    let exclude_fmt = reg_format(c"ExcludeClipboardContentFromMonitorProcessing");
    let sensitivity = if format_available(exclude_fmt) {
        ClipboardSensitivity::Concealed
    } else {
        ClipboardSensitivity::Normal
    };

    let result = if has_png && let Some(bytes) = read_global_bytes(png_fmt) {
        Some(ClipboardPayload {
            format: ClipboardFormat::Png,
            data: bytes,
            sensitivity,
        })
    } else if has_dib
        && let Some(dib) = read_global_bytes(CF_DIB)
        && let Some(png_bytes) = cf_dib_to_png(&dib)
    {
        Some(ClipboardPayload {
            format: ClipboardFormat::Png,
            data: png_bytes,
            sensitivity,
        })
    } else if has_text && let Some(raw_bytes) = read_global_bytes(CF_UNICODETEXT) {
        let wide: Vec<u16> = raw_bytes
            .chunks_exact(2)
            .map(|c| u16::from_ne_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        let raw = String::from_utf16_lossy(&wide);
        Some(ClipboardPayload {
            format: ClipboardFormat::Text,
            data: normalize_to_lf(&raw).into_bytes(),
            sensitivity,
        })
    } else if has_html && let Some(raw_html) = read_global_bytes(html_fmt) {
        Some(ClipboardPayload {
            format: ClipboardFormat::Html,
            data: unwrap_windows_html_format(&raw_html).into_bytes(),
            sensitivity,
        })
    } else {
        None
    };

    #[expect(unsafe_code, reason = "Close Win32 clipboard after reading")]
    // Safety: Matches `OpenClipboard` above.
    unsafe {
        let _ = CloseClipboard();
    }
    result
}

pub(super) fn write_clipboard(payload: &ClipboardPayload) -> bool {
    #[expect(unsafe_code, reason = "Open Win32 clipboard for writing")]
    // Safety: Null associates the open clipboard with the current task.
    if unsafe { OpenClipboard(ptr::null_mut()) } == 0 {
        return false;
    }
    #[expect(unsafe_code, reason = "Clear Win32 clipboard before setting formats")]
    // Safety: Clipboard is open.
    unsafe {
        let _ = EmptyClipboard();
    }

    let ok = match payload.format {
        ClipboardFormat::Png => {
            let png_fmt = reg_format(c"PNG");
            write_global_bytes(png_fmt, &payload.data)
        }
        ClipboardFormat::Html => {
            let html_fmt = reg_format(c"HTML Format");
            let text = String::from_utf8_lossy(&payload.data);
            let wrapped = wrap_windows_html_format(&text);
            write_global_bytes(html_fmt, &wrapped)
        }
        ClipboardFormat::Text => {
            let text = lf_to_crlf(&String::from_utf8_lossy(&payload.data));
            let mut bytes = Vec::with_capacity(text.len().saturating_mul(2).saturating_add(2));
            for unit in text.encode_utf16().chain(iter::once(0_u16)) {
                bytes.extend_from_slice(&unit.to_ne_bytes());
            }
            write_global_bytes(CF_UNICODETEXT, &bytes)
        }
    };

    if ok && payload.sensitivity == ClipboardSensitivity::Concealed {
        let zero = 0_u32.to_ne_bytes();
        let _ = write_global_bytes(
            reg_format(c"ExcludeClipboardContentFromMonitorProcessing"),
            &zero,
        );
        let _ = write_global_bytes(reg_format(c"CanIncludeInClipboardHistory"), &zero);
        let _ = write_global_bytes(reg_format(c"CanUploadToCloudClipboard"), &zero);
    }

    #[expect(unsafe_code, reason = "Close Win32 clipboard after writing")]
    // Safety: Matches `OpenClipboard` above.
    unsafe {
        let _ = CloseClipboard();
    }
    ok
}
