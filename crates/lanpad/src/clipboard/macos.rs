use std::ffi::{CStr, CString, c_char, c_void};
use std::mem::DropGuard;
use std::{mem, ptr, slice};

use super::{
    ClipboardFormat, ClipboardPayload, ClipboardRead, ClipboardSensitivity, normalize_to_lf,
};

#[link(name = "AppKit", kind = "framework")]
#[link(name = "objc")]
#[expect(unsafe_code, reason = "Objective-C runtime calls for NSPasteboard")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

fn with_autorelease_pool<T>(work: impl FnOnce() -> T) -> T {
    #[expect(
        unsafe_code,
        reason = "Create Objective-C autorelease pool for background thread"
    )]
    // Safety: Pairs with `objc_autoreleasePoolPop` in the drop guard below.
    let pool = unsafe { objc_autoreleasePoolPush() };
    let _guard = DropGuard::new(pool, |p| {
        #[expect(
            unsafe_code,
            reason = "Drain Objective-C autorelease pool on scope exit"
        )]
        // Safety: `p` came from `objc_autoreleasePoolPush` on this thread.
        unsafe {
            objc_autoreleasePoolPop(p);
        }
    });
    work()
}

fn get_class(name: &CStr) -> *mut c_void {
    #[expect(unsafe_code, reason = "Look up Objective-C class")]
    // Safety: `name` is a zero-ended class name.
    unsafe {
        objc_getClass(name.as_ptr())
    }
}

fn get_sel(name: &CStr) -> *mut c_void {
    #[expect(unsafe_code, reason = "Register Objective-C selector")]
    // Safety: `name` is a zero-ended selector name.
    unsafe {
        sel_registerName(name.as_ptr())
    }
}

fn general_pasteboard() -> *mut c_void {
    let cls = get_class(c"NSPasteboard");
    let sel = get_sel(c"generalPasteboard");
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend for generalPasteboard")]
    // Safety: Matches `+[NSPasteboard generalPasteboard]`.
    let send: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Call generalPasteboard")]
    // Safety: Valid class and selector pointers.
    unsafe {
        send(cls, sel)
    }
}

fn nsstring_from_str(s: &str) -> *mut c_void {
    let Ok(cstr) = CString::new(s) else {
        return ptr::null_mut();
    };
    let cls = get_class(c"NSString");
    let sel = get_sel(c"stringWithUTF8String:");
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend for stringWithUTF8String:")]
    // Safety: Matches `+[NSString stringWithUTF8String:]`.
    let send: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_char) -> *mut c_void =
        unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Call stringWithUTF8String:")]
    // Safety: `cstr` is a valid zero-ended UTF-8 string.
    unsafe {
        send(cls, sel, cstr.as_ptr())
    }
}

fn str_from_nsstring(ns: *mut c_void) -> Option<String> {
    if ns.is_null() {
        return None;
    }
    let sel = get_sel(c"UTF8String");
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend for UTF8String")]
    // Safety: Matches `-[NSString UTF8String]`.
    let send: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *const c_char =
        unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Call UTF8String")]
    // Safety: `ns` is non-null.
    let ptr = unsafe { send(ns, sel) };
    if ptr.is_null() {
        return None;
    }
    #[expect(unsafe_code, reason = "Read UTF-8 bytes from NSString")]
    // Safety: `ptr` is zero-ended for the current autorelease scope.
    let cstr = unsafe { CStr::from_ptr(ptr) };
    Some(cstr.to_string_lossy().into_owned())
}

fn nsdata_from_bytes(bytes: &[u8]) -> *mut c_void {
    let cls = get_class(c"NSData");
    let sel = get_sel(c"dataWithBytes:length:");
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend for dataWithBytes:length:")]
    // Safety: Matches `+[NSData dataWithBytes:length:]`.
    let send: unsafe extern "C" fn(*mut c_void, *mut c_void, *const u8, usize) -> *mut c_void =
        unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Call dataWithBytes:length:")]
    // Safety: `bytes` stays valid for `bytes.len()` bytes.
    unsafe {
        send(cls, sel, bytes.as_ptr(), bytes.len())
    }
}

fn bytes_from_nsdata(nsdata: *mut c_void) -> Option<Vec<u8>> {
    if nsdata.is_null() {
        return None;
    }
    let len_sel = get_sel(c"length");
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend for NSData length")]
    // Safety: Matches `-[NSData length]`.
    let send_len: unsafe extern "C" fn(*mut c_void, *mut c_void) -> usize =
        unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Call NSData length")]
    // Safety: `nsdata` is non-null.
    let len = unsafe { send_len(nsdata, len_sel) };
    if len == 0 {
        return None;
    }
    let bytes_sel = get_sel(c"bytes");
    #[expect(unsafe_code, reason = "Cast objc_msgSend for NSData bytes")]
    // Safety: Matches `-[NSData bytes]`.
    let send_bytes: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *const u8 =
        unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Call NSData bytes")]
    // Safety: `nsdata` is non-null.
    let ptr = unsafe { send_bytes(nsdata, bytes_sel) };
    if ptr.is_null() {
        return None;
    }
    #[expect(unsafe_code, reason = "Copy bytes from NSData")]
    // Safety: `ptr` is valid for `len` bytes during this call.
    let slice = unsafe { slice::from_raw_parts(ptr, len) };
    Some(slice.to_vec())
}

fn read_data_for_type(pb: *mut c_void, type_name: &str) -> Option<Vec<u8>> {
    let ns_type = nsstring_from_str(type_name);
    if ns_type.is_null() {
        return None;
    }
    let sel = get_sel(c"dataForType:");
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend for dataForType:")]
    // Safety: Matches `-[NSPasteboard dataForType:]`.
    let send: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
        unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Call dataForType:")]
    // Safety: `pb` and `ns_type` are valid pointers.
    let data = unsafe { send(pb, sel, ns_type) };
    bytes_from_nsdata(data)
}

fn has_pasteboard_type(pb: *mut c_void, type_name: &str) -> bool {
    let ns_type = nsstring_from_str(type_name);
    if ns_type.is_null() {
        return false;
    }
    let sel = get_sel(c"dataForType:");
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend for dataForType:")]
    // Safety: Matches `-[NSPasteboard dataForType:]`.
    let send: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
        unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Call dataForType:")]
    // Safety: `pb` and `ns_type` are valid pointers.
    let data = unsafe { send(pb, sel, ns_type) };
    !data.is_null()
}

pub(super) fn sequence_number() -> u64 {
    with_autorelease_pool(|| {
        let pb = general_pasteboard();
        if pb.is_null() {
            return 0;
        }
        let sel = get_sel(c"changeCount");
        let raw: unsafe extern "C" fn() = objc_msgSend;
        #[expect(unsafe_code, reason = "Cast objc_msgSend for changeCount")]
        // Safety: Matches `-[NSPasteboard changeCount]`.
        let send: unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize =
            unsafe { mem::transmute(raw) };
        #[expect(unsafe_code, reason = "Call changeCount")]
        // Safety: `pb` is non-null.
        let count = unsafe { send(pb, sel) };
        u64::try_from(count.max(0)).unwrap_or(0)
    })
}

pub(super) fn read_clipboard() -> ClipboardRead {
    with_autorelease_pool(|| {
        let pb = general_pasteboard();
        if pb.is_null() {
            return ClipboardRead::Busy;
        }
        let concealed = has_pasteboard_type(pb, "org.nspasteboard.ConcealedType")
            || has_pasteboard_type(pb, "org.nspasteboard.TransientType")
            || has_pasteboard_type(pb, "org.nspasteboard.AutoGeneratedType");
        let sensitivity = if concealed {
            ClipboardSensitivity::Concealed
        } else {
            ClipboardSensitivity::Normal
        };

        if let Some(png_bytes) = read_data_for_type(pb, "public.png") {
            return ClipboardRead::Ready(ClipboardPayload {
                format: ClipboardFormat::Png,
                data: png_bytes,
                sensitivity,
            });
        }

        let utf8_type = nsstring_from_str("public.utf8-plain-text");
        if utf8_type.is_null() {
            return ClipboardRead::Unsupported;
        }
        let sel = get_sel(c"stringForType:");
        let raw: unsafe extern "C" fn() = objc_msgSend;
        #[expect(unsafe_code, reason = "Cast objc_msgSend for stringForType:")]
        // Safety: Matches `-[NSPasteboard stringForType:]`.
        let send: unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            *mut c_void,
        ) -> *mut c_void = unsafe { mem::transmute(raw) };
        #[expect(unsafe_code, reason = "Call stringForType:")]
        // Safety: `pb` and `utf8_type` are valid pointers.
        let ns_str = unsafe { send(pb, sel, utf8_type) };
        let Some(text) = str_from_nsstring(ns_str) else {
            return ClipboardRead::Unsupported;
        };
        ClipboardRead::Ready(ClipboardPayload {
            format: ClipboardFormat::Text,
            data: normalize_to_lf(&text).into_bytes(),
            sensitivity,
        })
    })
}

pub(super) fn write_clipboard(payload: &ClipboardPayload) -> bool {
    with_autorelease_pool(|| write_clipboard_inner(payload))
}

fn write_clipboard_inner(payload: &ClipboardPayload) -> bool {
    let pb = general_pasteboard();
    if pb.is_null() {
        return false;
    }
    let clear_sel = get_sel(c"clearContents");
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend for clearContents")]
    // Safety: Matches `-[NSPasteboard clearContents]`.
    let send_clear: unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize =
        unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Call clearContents")]
    // Safety: `pb` is non-null.
    unsafe {
        let _ = send_clear(pb, clear_sel);
    }

    let set_data_sel = get_sel(c"setData:forType:");
    #[expect(unsafe_code, reason = "Cast objc_msgSend for setData:forType:")]
    // Safety: Matches `-[NSPasteboard setData:forType:]`.
    let send_set_data: unsafe extern "C" fn(
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut c_void,
    ) -> i8 = unsafe { mem::transmute(raw) };

    let ok = match payload.format {
        ClipboardFormat::Png => {
            let ns_data = nsdata_from_bytes(&payload.data);
            let ns_type = nsstring_from_str("public.png");
            if ns_data.is_null() || ns_type.is_null() {
                false
            } else {
                #[expect(unsafe_code, reason = "Write PNG data to NSPasteboard")]
                // Safety: `pb`, `ns_data`, and `ns_type` are valid pointers.
                unsafe {
                    send_set_data(pb, set_data_sel, ns_data, ns_type) != 0
                }
            }
        }
        ClipboardFormat::Html => {
            let ns_data = nsdata_from_bytes(&payload.data);
            let ns_type = nsstring_from_str("public.html");
            if ns_data.is_null() || ns_type.is_null() {
                false
            } else {
                #[expect(unsafe_code, reason = "Write HTML data to NSPasteboard")]
                // Safety: `pb`, `ns_data`, and `ns_type` are valid pointers.
                unsafe {
                    send_set_data(pb, set_data_sel, ns_data, ns_type) != 0
                }
            }
        }
        ClipboardFormat::Text => {
            let text = String::from_utf8_lossy(&payload.data);
            let ns_val = nsstring_from_str(&text);
            let ns_type = nsstring_from_str("public.utf8-plain-text");
            if ns_val.is_null() || ns_type.is_null() {
                false
            } else {
                let set_sel = get_sel(c"setString:forType:");
                #[expect(unsafe_code, reason = "Cast objc_msgSend for setString:forType:")]
                // Safety: Matches `-[NSPasteboard setString:forType:]`.
                let send_set: unsafe extern "C" fn(
                    *mut c_void,
                    *mut c_void,
                    *mut c_void,
                    *mut c_void,
                ) -> i8 = unsafe { mem::transmute(raw) };
                #[expect(unsafe_code, reason = "Write text string to NSPasteboard")]
                // Safety: `pb`, `ns_val`, and `ns_type` are valid pointers.
                unsafe {
                    send_set(pb, set_sel, ns_val, ns_type) != 0
                }
            }
        }
    };

    if ok && payload.sensitivity == ClipboardSensitivity::Concealed {
        let empty = nsdata_from_bytes(&[]);
        let concealed_type = nsstring_from_str("org.nspasteboard.ConcealedType");
        if !empty.is_null() && !concealed_type.is_null() {
            #[expect(unsafe_code, reason = "Mark concealed payload on NSPasteboard")]
            // Safety: `pb`, `empty`, and `concealed_type` are valid pointers.
            unsafe {
                let _ = send_set_data(pb, set_data_sel, empty, concealed_type);
            }
        }
    }
    ok
}
