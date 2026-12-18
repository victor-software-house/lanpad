use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

use lanpad_protocol::topology::Rect;

use super::objc::{
    create_focus_window, focus_window, objc_class, objc_send_isize, objc_send_ptr_arg,
    objc_send_u8, objc_send_void, restore_frontmost_app, save_frontmost_app, shared_ns_application,
};

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct CgPoint {
    pub(super) x: f64,
    pub(super) y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct CgSize {
    pub(super) width: f64,
    pub(super) height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct CgRect {
    pub(super) origin: CgPoint,
    pub(super) size: CgSize,
}

pub(super) type CgEventTapCallback =
    extern "C" fn(*mut c_void, u32, *mut c_void, *mut c_void) -> *mut c_void;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

static CURSOR_HIDDEN: AtomicBool = AtomicBool::new(false);

#[link(name = "System", kind = "framework")]
#[expect(unsafe_code, reason = "Main dispatch queue binding")]
unsafe extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

#[link(name = "AppKit", kind = "framework")]
#[expect(unsafe_code, reason = "Connect process to AppKit window server")]
unsafe extern "C" {
    fn NSApplicationLoad() -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
#[expect(unsafe_code, reason = "CoreFoundation run loop and string APIs")]
unsafe extern "C" {
    static kCFRunLoopCommonModes: *const c_void;
    static kCFBooleanTrue: *const c_void;
    fn CFStringCreateWithCString(
        alloc: *const c_void,
        c_str: *const i8,
        encoding: u32,
    ) -> *const c_void;
    fn CFRelease(cf: *const c_void);
    fn CFMachPortCreateRunLoopSource(
        allocator: *const c_void,
        port: *mut c_void,
        order: isize,
    ) -> *mut c_void;
    fn CFRunLoopGetCurrent() -> *mut c_void;
    fn CFRunLoopAddSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
    fn CFRunLoopRun();
}

#[link(name = "CoreGraphics", kind = "framework")]
#[expect(unsafe_code, reason = "CoreGraphics event tap and cursor APIs")]
unsafe extern "C" {
    fn _CGSDefaultConnection() -> u32;
    fn CGSSetConnectionProperty(
        cid: u32,
        target_cid: u32,
        key: *const c_void,
        value: *const c_void,
    ) -> i32;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> CgRect;
    fn CGDisplayHideCursor(display: u32) -> i32;
    fn CGDisplayShowCursor(display: u32) -> i32;
    fn CGAssociateMouseAndMouseCursorPosition(connected: i32) -> i32;
    fn CGWarpMouseCursorPosition(new_cursor_position: CgPoint) -> i32;
    fn CGSetLocalEventsSuppressionInterval(seconds: f64) -> i32;
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: u64,
        callback: CgEventTapCallback,
        tap_ctx: *mut c_void,
    ) -> *mut c_void;
    fn CGEventTapEnable(tap: *mut c_void, enable: bool);
    fn CGEventGetLocation(event: *const c_void) -> CgPoint;
    fn CGEventGetIntegerValueField(event: *const c_void, field: u32) -> i64;
    fn CGEventGetDoubleValueField(event: *const c_void, field: u32) -> f64;
    fn CGEventGetFlags(event: *const c_void) -> u64;
    fn CGEventCopyIOHIDEvent(event: *const c_void) -> *const c_void;
}

#[link(name = "IOKit", kind = "framework")]
#[expect(unsafe_code, reason = "IOKit HID event sender query")]
unsafe extern "C" {
    fn IOHIDEventGetSenderID(event: *const c_void) -> u64;
}

pub(super) fn init_cocoa_window_server() {
    #[expect(unsafe_code, reason = "Connect to macOS WindowServer")]
    // Safety: One-time AppKit connection setup.
    unsafe {
        let _ = NSApplicationLoad();
    }
}

pub(super) fn avoid_hesitating_cursor() {
    #[expect(unsafe_code, reason = "Set post-warp suppression interval")]
    // Safety: Plain float interval in seconds.
    unsafe {
        let _ = CGSetLocalEventsSuppressionInterval(0.0001);
    }
}

pub(super) fn enable_background_cursor() {
    #[expect(unsafe_code, reason = "Create CFString for background cursor key")]
    // Safety: Static zero-terminated UTF-8 key string.
    let key = unsafe {
        CFStringCreateWithCString(
            ptr::null(),
            c"SetsCursorInBackground".as_ptr(),
            K_CF_STRING_ENCODING_UTF8,
        )
    };
    if key.is_null() {
        return;
    }
    #[expect(unsafe_code, reason = "Query default WindowServer connection")]
    // Safety: Function takes no parameters.
    let cid = unsafe { _CGSDefaultConnection() };
    #[expect(unsafe_code, reason = "Enable background cursor property")]
    // Safety: `key` and `kCFBooleanTrue` are valid CoreFoundation refs.
    unsafe {
        let _ = CGSSetConnectionProperty(cid, cid, key, kCFBooleanTrue);
    }
    #[expect(unsafe_code, reason = "Release temporary CFString key")]
    // Safety: `key` came from `CFStringCreateWithCString`.
    unsafe {
        CFRelease(key);
    }
}

pub(super) fn primary_display_rect() -> Rect {
    let id = main_display_id();
    #[expect(unsafe_code, reason = "Query main display bounds")]
    // Safety: `id` is a valid active display identifier.
    let bounds = unsafe { CGDisplayBounds(id) };
    Rect {
        x: bounds.origin.x,
        y: bounds.origin.y,
        width: bounds.size.width,
        height: bounds.size.height,
    }
}

pub(super) fn create_event_tap(
    mask: u64,
    callback: CgEventTapCallback,
    state_ptr: *mut c_void,
) -> *mut c_void {
    #[expect(unsafe_code, reason = "Create CoreGraphics event tap")]
    // Safety: `callback` uses C calling convention and `state_ptr` lives for the run loop.
    unsafe {
        CGEventTapCreate(0, 0, 0, mask, callback, state_ptr)
    }
}

pub(super) fn attach_and_run_tap(tap: *mut c_void) -> bool {
    #[expect(unsafe_code, reason = "Create CFRunLoopSource from event tap")]
    // Safety: `tap` is non-null.
    let source = unsafe { CFMachPortCreateRunLoopSource(ptr::null(), tap, 0) };
    if source.is_null() {
        return false;
    }
    #[expect(unsafe_code, reason = "Read current CFRunLoop")]
    // Safety: Valid on the current thread.
    let run_loop = unsafe { CFRunLoopGetCurrent() };
    #[expect(unsafe_code, reason = "Attach tap source to run loop")]
    // Safety: `run_loop`, `source`, and `kCFRunLoopCommonModes` are valid refs.
    unsafe {
        CFRunLoopAddSource(run_loop, source, kCFRunLoopCommonModes);
    }
    #[expect(unsafe_code, reason = "Enable CGEventTap")]
    // Safety: `tap` stays valid during the run loop.
    unsafe {
        CGEventTapEnable(tap, true);
    }
    true
}

pub(super) fn run_cf_loop() {
    #[expect(unsafe_code, reason = "Run CoreFoundation tap loop")]
    // Safety: Enters the run loop for this thread.
    unsafe {
        CFRunLoopRun();
    }
}

pub(super) fn re_enable_tap(tap: *mut c_void) {
    if tap.is_null() {
        return;
    }
    #[expect(unsafe_code, reason = "Re-enable disabled CGEventTap")]
    // Safety: `tap` stays alive on the run loop of the tap thread.
    unsafe {
        CGEventTapEnable(tap, true);
    }
}

pub(super) fn read_location(ev: *const c_void) -> CgPoint {
    #[expect(unsafe_code, reason = "Call CGEventGetLocation")]
    // Safety: `ev` is a borrowed event ref.
    unsafe {
        CGEventGetLocation(ev)
    }
}

pub(super) fn read_int(ev: *const c_void, field: u32) -> i64 {
    #[expect(unsafe_code, reason = "Call CGEventGetIntegerValueField")]
    // Safety: `ev` is a borrowed event ref.
    unsafe {
        CGEventGetIntegerValueField(ev, field)
    }
}

pub(super) fn read_double(ev: *const c_void, field: u32) -> f64 {
    #[expect(unsafe_code, reason = "Call CGEventGetDoubleValueField")]
    // Safety: `ev` is a borrowed event ref.
    unsafe {
        CGEventGetDoubleValueField(ev, field)
    }
}

pub(super) fn read_flags(ev: *const c_void) -> u64 {
    #[expect(unsafe_code, reason = "Call CGEventGetFlags")]
    // Safety: `ev` is a borrowed event ref.
    unsafe {
        CGEventGetFlags(ev)
    }
}

pub(super) fn read_hid_sender_id(ev: *const c_void) -> Option<u64> {
    #[expect(unsafe_code, reason = "Copy underlying IOHIDEvent from CGEvent")]
    // Safety: `ev` is a borrowed CGEvent ref valid during the tap callback.
    let hid = unsafe { CGEventCopyIOHIDEvent(ev) };
    if hid.is_null() {
        return None;
    }
    #[expect(
        unsafe_code,
        reason = "Read IOHIDEvent sender registry ID and release retained ref"
    )]
    // Safety: `hid` is a retained non-null ref returned by `CGEventCopyIOHIDEvent`.
    let sender_id = unsafe {
        let id = IOHIDEventGetSenderID(hid);
        CFRelease(hid);
        id
    };
    (sender_id != 0).then_some(sender_id)
}

pub(super) fn dispatch_on_main(work: extern "C" fn(*mut c_void), ctx: *mut c_void) {
    #[expect(unsafe_code, reason = "Dispatch AppKit work onto main queue")]
    // Safety: `&_dispatch_main_q` is valid and `work` uses C calling convention.
    unsafe {
        dispatch_async_f(&raw const _dispatch_main_q, ctx, work);
    }
}

pub(super) fn run_main_app_loop() {
    let app = shared_ns_application();
    if app.is_null() {
        return;
    }
    objc_send_isize(app, c"setActivationPolicy:", 1);
    create_focus_window();
    objc_send_void(app, c"finishLaunching");
    objc_send_void(app, c"run");
}

pub(super) fn signal_main_app_stop() {
    let app = shared_ns_application();
    if !app.is_null() {
        dispatch_on_main(stop_main_loop, ptr::null_mut());
    }
}

pub(super) extern "C" fn enter_remote_on_main(_ctx: *mut c_void) {
    save_frontmost_app();
    if let Some(win) = focus_window() {
        objc_send_ptr_arg(win, c"makeKeyAndOrderFront:", ptr::null_mut());
    }
    let app = shared_ns_application();
    if !app.is_null() {
        objc_send_void(app, c"activate");
        objc_send_u8(app, c"activateIgnoringOtherApps:", 1);
    }
    avoid_hesitating_cursor();
    enable_background_cursor();
    let bounds = primary_display_rect();
    let park = CgPoint {
        x: bounds.x + bounds.width * 0.5,
        y: bounds.y + bounds.height * 0.5,
    };
    #[expect(
        unsafe_code,
        reason = "Park macOS cursor at display center before hiding"
    )]
    // Safety: `park` stores finite screen coordinates within display bounds.
    unsafe {
        let _ = CGWarpMouseCursorPosition(park);
    }
    if !CURSOR_HIDDEN.swap(true, Ordering::SeqCst) {
        let main_id = main_display_id();
        #[expect(unsafe_code, reason = "Hide CoreGraphics cursor")]
        // Safety: `main_id` came from `CGMainDisplayID`.
        unsafe {
            let _ = CGDisplayHideCursor(main_id);
        }
        let ns_cursor = objc_class(c"NSCursor");
        if !ns_cursor.is_null() {
            objc_send_void(ns_cursor, c"hide");
        }
    }
    #[expect(unsafe_code, reason = "Dissociate hardware mouse from macOS cursor")]
    // Safety: Zero stops local pointer motion from moving the cursor.
    unsafe {
        let _ = CGAssociateMouseAndMouseCursorPosition(0);
    }
}

pub(super) extern "C" fn leave_remote_on_main(ctx: *mut c_void) {
    let (x, y) = if ctx.is_null() {
        (0.0, 0.0)
    } else {
        #[expect(unsafe_code, reason = "Reclaim boxed warp coordinates")]
        // Safety: `ctx` was created with `Box::into_raw`.
        unsafe {
            *Box::from_raw(ctx.cast::<(f64, f64)>())
        }
    };
    avoid_hesitating_cursor();
    #[expect(unsafe_code, reason = "Warp macOS cursor back to return entry point")]
    // Safety: Plain screen coordinates.
    unsafe {
        let _ = CGWarpMouseCursorPosition(CgPoint { x, y });
    }
    #[expect(unsafe_code, reason = "Re-associate hardware mouse with macOS cursor")]
    // Safety: Non-zero restores normal pointer motion.
    unsafe {
        let _ = CGAssociateMouseAndMouseCursorPosition(1);
    }
    if CURSOR_HIDDEN.swap(false, Ordering::SeqCst) {
        let ns_cursor = objc_class(c"NSCursor");
        if !ns_cursor.is_null() {
            objc_send_void(ns_cursor, c"unhide");
        }
        let main_id = main_display_id();
        #[expect(unsafe_code, reason = "Show CoreGraphics cursor")]
        // Safety: `main_id` came from `CGMainDisplayID`.
        unsafe {
            let _ = CGDisplayShowCursor(main_id);
        }
    }
    if let Some(win) = focus_window() {
        objc_send_ptr_arg(win, c"orderOut:", ptr::null_mut());
    }
    restore_frontmost_app();
}

extern "C" fn stop_main_loop(_ctx: *mut c_void) {
    let app = shared_ns_application();
    if !app.is_null() {
        objc_send_ptr_arg(app, c"stop:", ptr::null_mut());
    }
}

fn main_display_id() -> u32 {
    #[expect(unsafe_code, reason = "Query main CGDirectDisplayID")]
    // Safety: `CGMainDisplayID` takes no parameters.
    unsafe {
        CGMainDisplayID()
    }
}
