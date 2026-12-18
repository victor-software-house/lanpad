use std::ffi::{CStr, c_void};
use std::sync::Mutex;
use std::{mem, process, ptr};

use super::ffi::{CgPoint, CgRect, CgSize};

// `NSWindowStyleMaskTitled` so `canBecomeKeyWindow` stays true for cursor
// hiding.
const FOCUS_WINDOW_STYLE_MASK: usize = 1;
// `CanJoinAllSpaces | Transient | IgnoresCycle | FullScreenAuxiliary` so
// activating the 1x1 transparent focus window never triggers a macOS Space
// switch.
const FOCUS_WINDOW_COLLECTION_BEHAVIOR: usize = (1 << 0) | (1 << 3) | (1 << 6) | (1 << 8);
// `NSStatusWindowLevel` keeps the transparent focus window on the active Space.
const FOCUS_WINDOW_LEVEL: isize = 25;

static PREV_APP: Mutex<usize> = Mutex::new(0);
static FOCUS_WIN: Mutex<usize> = Mutex::new(0);

#[link(name = "objc")]
#[expect(unsafe_code, reason = "Objective-C runtime calls for cursor control")]
unsafe extern "C" {
    fn objc_getClass(name: *const i8) -> *mut c_void;
    fn sel_registerName(name: *const i8) -> *mut c_void;
    fn objc_msgSend();
}

pub(super) fn objc_class(name: &CStr) -> *mut c_void {
    #[expect(unsafe_code, reason = "Look up Objective-C class")]
    // Safety: Null-ended class name.
    unsafe {
        objc_getClass(name.as_ptr())
    }
}

fn objc_sel(name: &CStr) -> *mut c_void {
    #[expect(unsafe_code, reason = "Register Objective-C selector")]
    // Safety: Null-ended method name.
    unsafe {
        sel_registerName(name.as_ptr())
    }
}

pub(super) fn objc_send_ptr(target: *mut c_void, sel_name: &CStr) -> *mut c_void {
    let sel = objc_sel(sel_name);
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend to id-returning function")]
    // Safety: Matches C type.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Invoke id-returning selector")]
    // Safety: Valid call.
    unsafe {
        f(target, sel)
    }
}

pub(super) fn objc_send_void(target: *mut c_void, sel_name: &CStr) {
    let sel = objc_sel(sel_name);
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend to void function")]
    // Safety: Matches C type.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) = unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Invoke void selector")]
    // Safety: Valid call.
    unsafe {
        f(target, sel);
    }
}

pub(super) fn objc_send_u8(target: *mut c_void, sel_name: &CStr, val: u8) {
    let sel = objc_sel(sel_name);
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend to byte-arg function")]
    // Safety: Matches C type.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, u8) = unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Invoke byte-arg selector")]
    // Safety: Valid call.
    unsafe {
        f(target, sel, val);
    }
}

pub(super) fn objc_send_isize(target: *mut c_void, sel_name: &CStr, val: isize) {
    let sel = objc_sel(sel_name);
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend to integer-arg function")]
    // Safety: Matches C type.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, isize) = unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Invoke integer-arg selector")]
    // Safety: Valid call.
    unsafe {
        f(target, sel, val);
    }
}

pub(super) fn objc_send_ptr_arg(target: *mut c_void, sel_name: &CStr, arg: *mut c_void) {
    let sel = objc_sel(sel_name);
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend to pointer-arg function")]
    // Safety: Matches C type.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
        unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Invoke pointer-arg selector")]
    // Safety: Valid call.
    unsafe {
        f(target, sel, arg);
    }
}

fn objc_send_f64(target: *mut c_void, sel_name: &CStr, val: f64) {
    let sel = objc_sel(sel_name);
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend to float-arg function")]
    // Safety: Matches C type.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, f64) = unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Invoke float-arg selector")]
    // Safety: Valid call.
    unsafe {
        f(target, sel, val);
    }
}

fn objc_send_usize(target: *mut c_void, sel_name: &CStr, val: usize) {
    let sel = objc_sel(sel_name);
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend to usize-arg function")]
    // Safety: Matches NSUInteger ABI.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) = unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Invoke usize-arg selector")]
    // Safety: Valid call.
    unsafe {
        f(target, sel, val);
    }
}

fn objc_send_ret_i32(target: *mut c_void, sel_name: &CStr) -> i32 {
    let sel = objc_sel(sel_name);
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend to i32-returning function")]
    // Safety: Matches pid_t return ABI.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32 = unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Invoke i32-returning selector")]
    // Safety: Valid call.
    unsafe {
        f(target, sel)
    }
}

pub(super) fn create_focus_window() {
    let cls = objc_class(c"NSWindow");
    if cls.is_null() {
        return;
    }
    let alloc = objc_send_ptr(cls, c"alloc");
    if alloc.is_null() {
        return;
    }
    let sel = objc_sel(c"initWithContentRect:styleMask:backing:defer:");
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend to NSWindow init function")]
    // Safety: Matches the init method type.
    let init_fn: unsafe extern "C" fn(
        *mut c_void,
        *mut c_void,
        CgRect,
        usize,
        usize,
        u8,
    ) -> *mut c_void = unsafe { mem::transmute(raw) };
    let rect = CgRect {
        origin: CgPoint { x: 0.0, y: 0.0 },
        size: CgSize {
            width: 1.0,
            height: 1.0,
        },
    };
    #[expect(unsafe_code, reason = "Create 1x1 transparent window for cursor hide")]
    // Safety: Window pointer came from alloc.
    let win = unsafe { init_fn(alloc, sel, rect, FOCUS_WINDOW_STYLE_MASK, 2, 0) };
    if win.is_null() {
        return;
    }
    objc_send_usize(
        win,
        c"setCollectionBehavior:",
        FOCUS_WINDOW_COLLECTION_BEHAVIOR,
    );
    objc_send_isize(win, c"setLevel:", FOCUS_WINDOW_LEVEL);
    objc_send_u8(win, c"setHidesOnDeactivate:", 0);
    objc_send_u8(win, c"setCanHide:", 0);
    objc_send_f64(win, c"setAlphaValue:", 0.01);
    objc_send_u8(win, c"setIgnoresMouseEvents:", 1);
    if let Ok(mut guard) = FOCUS_WIN.lock() {
        *guard = win.expose_provenance();
    }
}

pub(super) fn focus_window() -> Option<*mut c_void> {
    let raw = FOCUS_WIN.lock().map_or(0, |g| *g);
    (raw != 0).then(|| ptr::with_exposed_provenance_mut(raw))
}

pub(super) fn shared_ns_application() -> *mut c_void {
    let cls = objc_class(c"NSApplication");
    if cls.is_null() {
        ptr::null_mut()
    } else {
        objc_send_ptr(cls, c"sharedApplication")
    }
}

pub(super) fn save_frontmost_app() {
    let ws_cls = objc_class(c"NSWorkspace");
    if ws_cls.is_null() {
        return;
    }
    let ws = objc_send_ptr(ws_cls, c"sharedWorkspace");
    if ws.is_null() {
        return;
    }
    let front = objc_send_ptr(ws, c"frontmostApplication");
    if front.is_null() {
        return;
    }
    if i32::try_from(process::id())
        .is_ok_and(|my_pid| objc_send_ret_i32(front, c"processIdentifier") == my_pid)
    {
        return;
    }
    let retained = objc_send_ptr(front, c"retain");
    if let Ok(mut guard) = PREV_APP.lock() {
        let old = *guard;
        *guard = retained.expose_provenance();
        if old != 0 {
            objc_send_void(ptr::with_exposed_provenance_mut(old), c"release");
        }
    }
}

pub(super) fn restore_frontmost_app() {
    let prev = PREV_APP.lock().map_or(0, |mut g| mem::replace(&mut *g, 0));
    if prev != 0 {
        let app = ptr::with_exposed_provenance_mut(prev);
        objc_send_isize(app, c"activateWithOptions:", 2);
        objc_send_void(app, c"release");
    }
}
