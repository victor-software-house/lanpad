use std::ffi::{CStr, c_void};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};
use std::{iter, mem, ptr, slice, thread};

use super::engine::{ClipboardEngine, ClipboardProbe, DEFAULT_FETCH_TIMEOUT};
use super::protocol::{
    ClipboardFormat, ClipboardFormatSet, ClipboardOffer, ClipboardSensitivity, lf_to_crlf,
    normalize_to_lf, unwrap_windows_html_format, wrap_windows_html_format,
};
use super::windows_gdiplus::{dib_to_png, png_to_dib};

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const GMEM_MOVEABLE: u32 = 0x0002;
const WM_RENDERFORMAT: u32 = 0x0305;
const WM_RENDERALLFORMATS: u32 = 0x0306;
const WM_DESTROYCLIPBOARD: u32 = 0x0307;
const WM_APP_SET_OFFER: u32 = 0x8001;

const OWNER_CLASS_NAME: &[u16] = &[
    0x004c, 0x0061, 0x006e, 0x0070, 0x0061, 0x0064, 0x0043, 0x006c, 0x0069, 0x0070, 0x004f, 0x0077,
    0x006e, 0x0065, 0x0072, 0,
];

#[repr(C)]
struct WndClassExW {
    cb_size: u32,
    style: u32,
    lpfn_wnd_proc: unsafe extern "system" fn(*mut c_void, u32, usize, isize) -> isize,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: *mut c_void,
    h_icon: *mut c_void,
    h_cursor: *mut c_void,
    hbr_background: *mut c_void,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
    h_icon_sm: *mut c_void,
}

#[repr(C)]
struct Msg {
    hwnd: *mut c_void,
    message: u32,
    w_param: usize,
    l_param: isize,
    time: u32,
    pt_x: i32,
    pt_y: i32,
}

#[expect(unsafe_code, reason = "Win32 user32 clipboard and window bindings")]
#[link(name = "user32")]
unsafe extern "system" {
    fn GetClipboardSequenceNumber() -> u32;
    fn GetClipboardOwner() -> *mut c_void;
    fn OpenClipboard(hwnd_new_owner: *mut c_void) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn IsClipboardFormatAvailable(format: u32) -> i32;
    fn GetClipboardData(format: u32) -> *mut c_void;
    fn SetClipboardData(format: u32, h_mem: *mut c_void) -> *mut c_void;
    fn RegisterClipboardFormatA(name: *const i8) -> u32;
    fn RegisterClassExW(wc: *const WndClassExW) -> u16;
    fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: *mut c_void,
        menu: *mut c_void,
        instance: *mut c_void,
        param: *mut c_void,
    ) -> *mut c_void;
    fn DefWindowProcW(hwnd: *mut c_void, msg: u32, w_param: usize, l_param: isize) -> isize;
    fn GetMessageW(msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn PostMessageW(hwnd: *mut c_void, msg: u32, w_param: usize, l_param: isize) -> i32;
}

#[expect(unsafe_code, reason = "Win32 kernel32 global memory bindings")]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
    fn GlobalLock(h_mem: *mut c_void) -> *mut c_void;
    fn GlobalUnlock(h_mem: *mut c_void) -> i32;
    fn GlobalFree(h_mem: *mut c_void) -> *mut c_void;
    fn GlobalSize(h_mem: *mut c_void) -> usize;
    fn GetModuleHandleW(module_name: *const u16) -> *mut c_void;
}

struct ActiveOwnerOffer {
    generation: u64,
    engine: Weak<ClipboardEngine>,
}

struct OfferPost {
    offer: ClipboardOffer,
    engine: Arc<ClipboardEngine>,
}

static OWNER_HWND: OnceLock<usize> = OnceLock::new();
static ACTIVE_OFFER: Mutex<Option<ActiveOwnerOffer>> = Mutex::new(None);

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

fn png_format() -> u32 {
    reg_format(c"PNG")
}

fn html_format() -> u32 {
    reg_format(c"HTML Format")
}

fn rtf_format() -> u32 {
    reg_format(c"Rich Text Format")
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
    // Safety: Clipboard is open (or inside `WM_RENDERFORMAT`) and `handle` is unlocked.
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

fn promise_delayed_format(fmt: u32) {
    if fmt == 0 {
        return;
    }
    #[expect(
        unsafe_code,
        reason = "Register delayed clipboard rendering with NULL handle"
    )]
    // Safety: Clipboard is open and owned by our persistent window.
    unsafe {
        let _ = SetClipboardData(fmt, ptr::null_mut());
    }
}

fn is_clipboard_owned_by_us() -> bool {
    let Some(&raw_owner) = OWNER_HWND.get() else {
        return false;
    };
    if raw_owner == 0 {
        return false;
    }
    #[expect(unsafe_code, reason = "Check current Win32 clipboard owner window")]
    // Safety: Takes no arguments.
    let current = unsafe { GetClipboardOwner() };
    !current.is_null() && current.expose_provenance() == raw_owner
}

pub(super) fn probe_clipboard() -> ClipboardProbe {
    if is_clipboard_owned_by_us() {
        return ClipboardProbe::Busy;
    }
    let mut formats = ClipboardFormatSet::EMPTY;
    if format_available(CF_UNICODETEXT) {
        formats.insert(ClipboardFormat::Text);
    }
    if format_available(html_format()) {
        formats.insert(ClipboardFormat::Html);
    }
    if format_available(rtf_format()) {
        formats.insert(ClipboardFormat::Rtf);
    }
    if format_available(png_format()) || format_available(CF_DIB) {
        formats.insert(ClipboardFormat::Image);
    }
    if formats.is_empty() {
        return ClipboardProbe::Unsupported;
    }
    let concealed = format_available(reg_format(c"ExcludeClipboardContentFromMonitorProcessing"));
    let sensitivity = if concealed {
        ClipboardSensitivity::Concealed
    } else {
        ClipboardSensitivity::Normal
    };
    ClipboardProbe::Ready {
        formats,
        sensitivity,
    }
}

pub(super) fn read_format(format: ClipboardFormat) -> Option<Vec<u8>> {
    #[expect(unsafe_code, reason = "Open Win32 clipboard for on-demand read")]
    // Safety: Null associates the open clipboard with the current task.
    if unsafe { OpenClipboard(ptr::null_mut()) } == 0 {
        return None;
    }

    let out = match format {
        ClipboardFormat::Text => read_global_bytes(CF_UNICODETEXT).map(|raw_bytes| {
            let wide: Vec<u16> = raw_bytes
                .chunks_exact(2)
                .map(|c| u16::from_ne_bytes([c[0], c[1]]))
                .take_while(|&u| u != 0)
                .collect();
            let raw = String::from_utf16_lossy(&wide);
            normalize_to_lf(&raw).into_bytes()
        }),
        ClipboardFormat::Html => read_global_bytes(html_format())
            .map(|raw_html| unwrap_windows_html_format(&raw_html).into_bytes()),
        ClipboardFormat::Rtf => read_global_bytes(rtf_format()),
        ClipboardFormat::Image => {
            if let Some(png) = read_global_bytes(png_format()) {
                Some(png)
            } else {
                let dib = read_global_bytes(CF_DIB)?;
                dib_to_png(&dib)
            }
        }
    };

    #[expect(unsafe_code, reason = "Close Win32 clipboard after on-demand read")]
    // Safety: Matches `OpenClipboard` above.
    unsafe {
        let _ = CloseClipboard();
    }
    out
}

fn handle_set_offer(hwnd: *mut c_void, post: OfferPost) {
    #[expect(
        unsafe_code,
        reason = "Open Win32 clipboard with persistent owner window"
    )]
    // Safety: `hwnd` is our message-only clipboard owner window.
    if unsafe { OpenClipboard(hwnd) } == 0 {
        post.engine.clear_promise_pending(post.offer.generation);
        return;
    }

    #[expect(
        unsafe_code,
        reason = "Clear Win32 clipboard before setting delayed formats"
    )]
    // Safety: Clipboard is open.
    unsafe {
        let _ = EmptyClipboard();
    }

    if let Ok(mut guard) = ACTIVE_OFFER.lock() {
        *guard = Some(ActiveOwnerOffer {
            generation: post.offer.generation,
            engine: Arc::downgrade(&post.engine),
        });
    }

    if post.offer.formats.contains(ClipboardFormat::Text) {
        promise_delayed_format(CF_UNICODETEXT);
    }
    if post.offer.formats.contains(ClipboardFormat::Html) {
        promise_delayed_format(html_format());
    }
    if post.offer.formats.contains(ClipboardFormat::Rtf) {
        promise_delayed_format(rtf_format());
    }
    if post.offer.formats.contains(ClipboardFormat::Image) {
        promise_delayed_format(png_format());
        promise_delayed_format(CF_DIB);
    }

    if post.offer.sensitivity == ClipboardSensitivity::Concealed {
        let zero = 0_u32.to_ne_bytes();
        let _ = write_global_bytes(
            reg_format(c"ExcludeClipboardContentFromMonitorProcessing"),
            &zero,
        );
        let _ = write_global_bytes(reg_format(c"CanIncludeInClipboardHistory"), &zero);
        let _ = write_global_bytes(reg_format(c"CanUploadToCloudClipboard"), &zero);
    }

    #[expect(
        unsafe_code,
        reason = "Close Win32 clipboard after registering delayed formats"
    )]
    // Safety: Matches `OpenClipboard` above.
    unsafe {
        let _ = CloseClipboard();
    }
    post.engine
        .record_promised_seq(post.offer.generation, sequence_number());
}

fn handle_render_format(fmt: u32) {
    let png_id = png_format();
    let html_id = html_format();
    let rtf_id = rtf_format();

    let requested = if fmt == CF_UNICODETEXT {
        ClipboardFormat::Text
    } else if fmt == html_id && html_id != 0 {
        ClipboardFormat::Html
    } else if fmt == rtf_id && rtf_id != 0 {
        ClipboardFormat::Rtf
    } else if fmt == CF_DIB || (fmt == png_id && png_id != 0) {
        ClipboardFormat::Image
    } else {
        return;
    };

    let active = ACTIVE_OFFER
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|a| (a.generation, a.engine.upgrade())));
    let Some((generation, Some(engine))) = active else {
        return;
    };

    let Some(bytes) = engine.fetch_remote_format(generation, requested, DEFAULT_FETCH_TIMEOUT)
    else {
        return;
    };

    let wrote = if fmt == CF_UNICODETEXT {
        let text = lf_to_crlf(&String::from_utf8_lossy(&bytes));
        let mut wide = Vec::with_capacity(text.len().saturating_mul(2).saturating_add(2));
        for unit in text.encode_utf16().chain(iter::once(0_u16)) {
            wide.extend_from_slice(&unit.to_ne_bytes());
        }
        write_global_bytes(CF_UNICODETEXT, &wide)
    } else if fmt == html_id {
        let text = String::from_utf8_lossy(&bytes);
        let wrapped = wrap_windows_html_format(&text);
        write_global_bytes(html_id, &wrapped)
    } else if fmt == rtf_id {
        write_global_bytes(rtf_id, &bytes)
    } else if fmt == png_id {
        write_global_bytes(png_id, &bytes)
    } else if fmt == CF_DIB
        && let Some(dib) = png_to_dib(&bytes)
    {
        write_global_bytes(CF_DIB, &dib)
    } else {
        false
    };
    if wrote {
        engine.record_promised_seq(generation, sequence_number());
    }
}

#[expect(
    unsafe_code,
    reason = "Win32 WndProc callback for delayed clipboard rendering"
)]
unsafe extern "system" fn clipboard_wnd_proc(
    hwnd: *mut c_void,
    msg: u32,
    w_param: usize,
    l_param: isize,
) -> isize {
    match msg {
        WM_APP_SET_OFFER => {
            if l_param != 0 {
                let raw_ptr =
                    ptr::with_exposed_provenance_mut::<OfferPost>(l_param.cast_unsigned());
                #[expect(unsafe_code, reason = "Reclaim OfferPost passed via PostMessageW")]
                // Safety: `l_param` came from `Box::into_raw(Box::new(OfferPost))`.
                let post = unsafe { Box::from_raw(raw_ptr) };
                handle_set_offer(hwnd, *post);
            }
            0
        }
        WM_RENDERFORMAT => {
            if let Ok(fmt) = u32::try_from(w_param) {
                handle_render_format(fmt);
            }
            0
        }
        WM_RENDERALLFORMATS => 0,
        WM_DESTROYCLIPBOARD => {
            let lost = ACTIVE_OFFER.lock().ok().and_then(|mut g| g.take());
            if let Some(active) = lost
                && let Some(engine) = active.engine.upgrade()
            {
                engine.on_remote_lost(active.generation);
            }
            0
        }
        _ => {
            #[expect(
                unsafe_code,
                reason = "Forward unhandled window messages to DefWindowProcW"
            )]
            // Safety: Standard Win32 default message processing.
            unsafe {
                DefWindowProcW(hwnd, msg, w_param, l_param)
            }
        }
    }
}

fn ensure_owner_hwnd() -> *mut c_void {
    let raw = *OWNER_HWND.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<usize>(1);
        let spawned = thread::Builder::new()
            .name("lanpad-win-clip".to_owned())
            .spawn(move || {
                #[expect(unsafe_code, reason = "Query current module handle for window class")]
                // Safety: Null module name returns current executable handle.
                let h_instance = unsafe { GetModuleHandleW(ptr::null()) };
                let wc = WndClassExW {
                    cb_size: u32::try_from(mem::size_of::<WndClassExW>()).unwrap_or(0),
                    style: 0,
                    lpfn_wnd_proc: clipboard_wnd_proc,
                    cb_cls_extra: 0,
                    cb_wnd_extra: 0,
                    h_instance,
                    h_icon: ptr::null_mut(),
                    h_cursor: ptr::null_mut(),
                    hbr_background: ptr::null_mut(),
                    lpsz_menu_name: ptr::null(),
                    lpsz_class_name: OWNER_CLASS_NAME.as_ptr(),
                    h_icon_sm: ptr::null_mut(),
                };
                #[expect(
                    unsafe_code,
                    reason = "Register persistent clipboard owner window class"
                )]
                // Safety: `wc` is properly initialized with static UTF-16 class name.
                let _ = unsafe { RegisterClassExW(&raw const wc) };

                let hwnd_message = ptr::without_provenance_mut::<c_void>(usize::MAX - 2);
                #[expect(unsafe_code, reason = "Create persistent message-only clipboard owner")]
                // Safety: `OWNER_CLASS_NAME` is registered and zero-ended UTF-16.
                let hwnd = unsafe {
                    CreateWindowExW(
                        0,
                        OWNER_CLASS_NAME.as_ptr(),
                        ptr::null(),
                        0,
                        0,
                        0,
                        0,
                        0,
                        hwnd_message,
                        ptr::null_mut(),
                        h_instance,
                        ptr::null_mut(),
                    )
                };
                let _ = tx.send(hwnd.expose_provenance());
                if hwnd.is_null() {
                    return;
                }
                let mut msg = Msg {
                    hwnd: ptr::null_mut(),
                    message: 0,
                    w_param: 0,
                    l_param: 0,
                    time: 0,
                    pt_x: 0,
                    pt_y: 0,
                };
                loop {
                    #[expect(unsafe_code, reason = "Wait for clipboard messages on owner thread")]
                    // Safety: `msg` is a valid mutable `MSG` struct.
                    let ret = unsafe { GetMessageW(&raw mut msg, ptr::null_mut(), 0, 0) };
                    if ret <= 0 {
                        break;
                    }
                    #[expect(unsafe_code, reason = "Translate Win32 message")]
                    // Safety: `msg` was filled by `GetMessageW`.
                    unsafe {
                        let _ = TranslateMessage(&raw const msg);
                    }
                    #[expect(unsafe_code, reason = "Dispatch Win32 message to clipboard WndProc")]
                    // Safety: `msg` was filled by `GetMessageW`.
                    unsafe {
                        let _ = DispatchMessageW(&raw const msg);
                    }
                }
            });
        if spawned.is_err() {
            return 0;
        }
        rx.recv().unwrap_or(0)
    });
    if raw == 0 { ptr::null_mut() } else { ptr::with_exposed_provenance_mut(raw) }
}

pub(super) fn promise_remote(offer: ClipboardOffer, engine: Arc<ClipboardEngine>) {
    let hwnd = ensure_owner_hwnd();
    if hwnd.is_null() {
        engine.clear_promise_pending(offer.generation);
        return;
    }
    let post = Box::new(OfferPost { offer, engine });
    let raw_ptr = Box::into_raw(post);
    let l_param = raw_ptr.expose_provenance().cast_signed();
    #[expect(
        unsafe_code,
        reason = "Post delayed clipboard offer to persistent owner window"
    )]
    // Safety: `hwnd` is alive on `lanpad-win-clip`; `raw_ptr` is reclaimed by `WndProc` on success.
    let posted = unsafe { PostMessageW(hwnd, WM_APP_SET_OFFER, 0, l_param) };
    if posted == 0 {
        #[expect(unsafe_code, reason = "Reclaim OfferPost after failed PostMessageW")]
        // Safety: `PostMessageW` failed so `WndProc` never received `raw_ptr`.
        let reclaimed = unsafe { Box::from_raw(raw_ptr) };
        reclaimed
            .engine
            .clear_promise_pending(reclaimed.offer.generation);
    }
}
