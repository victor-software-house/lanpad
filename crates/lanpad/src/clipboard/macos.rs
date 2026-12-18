use std::collections::BTreeMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::mem::DropGuard;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use std::{mem, ptr, slice};

use super::engine::{ClipboardEngine, ClipboardProbe};
use super::protocol::{
    ClipboardFormat, ClipboardFormatSet, ClipboardOffer, ClipboardSensitivity, normalize_to_lf,
};

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const MAIN_THREAD_FETCH_TIMEOUT: Duration = Duration::from_secs(2);

#[link(name = "System", kind = "framework")]
#[expect(unsafe_code, reason = "Main dispatch queue binding for NSPasteboard")]
unsafe extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

#[link(name = "AppKit", kind = "framework")]
#[link(name = "objc")]
#[expect(unsafe_code, reason = "Objective-C runtime calls for NSPasteboard")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
    fn objc_allocateClassPair(
        superclass: *mut c_void,
        name: *const c_char,
        extra_bytes: usize,
    ) -> *mut c_void;
    fn class_addMethod(
        cls: *mut c_void,
        name: *mut c_void,
        imp: *const c_void,
        types: *const c_char,
    ) -> i8;
    fn objc_registerClassPair(cls: *mut c_void);
}

#[link(name = "CoreFoundation", kind = "framework")]
#[expect(unsafe_code, reason = "CoreFoundation data and string bindings")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
    fn CFStringCreateWithCString(
        alloc: *const c_void,
        c_str: *const c_char,
        encoding: u32,
    ) -> *const c_void;
    fn CFDataCreate(alloc: *const c_void, bytes: *const u8, length: isize) -> *const c_void;
    fn CFDataCreateMutable(alloc: *const c_void, capacity: isize) -> *mut c_void;
    fn CFDataGetLength(the_data: *const c_void) -> isize;
    fn CFDataGetBytePtr(the_data: *const c_void) -> *const u8;
}

#[link(name = "ImageIO", kind = "framework")]
#[expect(
    unsafe_code,
    reason = "ImageIO bindings for lossless TIFF to PNG conversion"
)]
unsafe extern "C" {
    fn CGImageSourceCreateWithData(data: *const c_void, options: *const c_void) -> *mut c_void;
    fn CGImageDestinationCreateWithData(
        data: *mut c_void,
        uti: *const c_void,
        count: usize,
        options: *const c_void,
    ) -> *mut c_void;
    fn CGImageDestinationAddImageFromSource(
        idst: *mut c_void,
        isrc: *mut c_void,
        index: usize,
        properties: *const c_void,
    );
    fn CGImageDestinationFinalize(idst: *mut c_void) -> bool;
}

struct ProviderContext {
    generation: u64,
    engine: Weak<ClipboardEngine>,
}

struct PromiseJob {
    offer: ClipboardOffer,
    engine: Arc<ClipboardEngine>,
}

static PROVIDER_CLASS: OnceLock<usize> = OnceLock::new();
static PROVIDERS: Mutex<BTreeMap<usize, ProviderContext>> = Mutex::new(BTreeMap::new());

fn with_autorelease_pool<T>(work: impl FnOnce() -> T) -> T {
    #[expect(
        unsafe_code,
        reason = "Create Objective-C autorelease pool for current thread"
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

fn send_ptr0(target: *mut c_void, sel_name: &CStr) -> *mut c_void {
    let sel = get_sel(sel_name);
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend for zero-arg id selector")]
    // Safety: Matches Objective-C ABI for `id (*)(id, SEL)`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Invoke zero-arg id selector")]
    // Safety: Caller verified `target` is valid.
    unsafe {
        f(target, sel)
    }
}

fn send_ptr1(target: *mut c_void, sel_name: &CStr, arg: *mut c_void) -> *mut c_void {
    let sel = get_sel(sel_name);
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend for one-arg id selector")]
    // Safety: Matches Objective-C ABI for `id (*)(id, SEL, id)`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
        unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Invoke one-arg id selector")]
    // Safety: Caller verified `target` and `arg` are valid.
    unsafe {
        f(target, sel, arg)
    }
}

fn send_bool1(target: *mut c_void, sel_name: &CStr, arg: *mut c_void) -> bool {
    let sel = get_sel(sel_name);
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend for one-arg BOOL selector")]
    // Safety: Matches Objective-C ABI for `BOOL (*)(id, SEL, id)`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i8 =
        unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Invoke one-arg BOOL selector")]
    // Safety: Caller verified `target` and `arg` are valid.
    unsafe {
        f(target, sel, arg) != 0
    }
}

fn send_bool2(target: *mut c_void, sel_name: &CStr, arg1: *mut c_void, arg2: *mut c_void) -> bool {
    let sel = get_sel(sel_name);
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend for two-arg BOOL selector")]
    // Safety: Matches Objective-C ABI for `BOOL (*)(id, SEL, id, id)`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> i8 =
        unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Invoke two-arg BOOL selector")]
    // Safety: Caller verified `target`, `arg1`, and `arg2` are valid.
    unsafe {
        f(target, sel, arg1, arg2) != 0
    }
}

fn send_void0(target: *mut c_void, sel_name: &CStr) {
    let sel = get_sel(sel_name);
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend for void selector")]
    // Safety: Matches Objective-C ABI for `void (*)(id, SEL)`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) = unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Invoke void selector")]
    // Safety: Caller verified `target` is valid.
    unsafe {
        f(target, sel);
    }
}

fn send_isize0(target: *mut c_void, sel_name: &CStr) -> isize {
    let sel = get_sel(sel_name);
    let raw: unsafe extern "C" fn() = objc_msgSend;
    #[expect(unsafe_code, reason = "Cast objc_msgSend for NSInteger selector")]
    // Safety: Matches Objective-C ABI for `NSInteger (*)(id, SEL)`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize = unsafe { mem::transmute(raw) };
    #[expect(unsafe_code, reason = "Invoke NSInteger selector")]
    // Safety: Caller verified `target` is valid.
    unsafe {
        f(target, sel)
    }
}

fn general_pasteboard() -> *mut c_void {
    let cls = get_class(c"NSPasteboard");
    if cls.is_null() {
        ptr::null_mut()
    } else {
        send_ptr0(cls, c"generalPasteboard")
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
    bytes_from_nsdata(send_ptr1(pb, c"dataForType:", ns_type))
}

fn nsarray_contains(array: *mut c_void, type_name: &str) -> bool {
    if array.is_null() {
        return false;
    }
    let ns_type = nsstring_from_str(type_name);
    if ns_type.is_null() {
        return false;
    }
    send_bool1(array, c"containsObject:", ns_type)
}

fn imageio_to_png(raw: &[u8]) -> Option<Vec<u8>> {
    let src_len = isize::try_from(raw.len()).ok()?;
    #[expect(unsafe_code, reason = "Wrap source image bytes in CFData")]
    // Safety: `raw` is valid for `src_len` bytes during `CFDataCreate`.
    let cf_in = unsafe { CFDataCreate(ptr::null(), raw.as_ptr(), src_len) };
    if cf_in.is_null() {
        return None;
    }
    let _in_guard = DropGuard::new(cf_in, |p| {
        #[expect(unsafe_code, reason = "Release input CFData")]
        // Safety: `p` was returned by `CFDataCreate`.
        unsafe {
            CFRelease(p);
        }
    });

    #[expect(unsafe_code, reason = "Create CGImageSource from pasteboard bytes")]
    // Safety: `cf_in` is a valid non-null CFDataRef.
    let src = unsafe { CGImageSourceCreateWithData(cf_in, ptr::null()) };
    if src.is_null() {
        return None;
    }
    let _src_guard = DropGuard::new(src, |p| {
        #[expect(unsafe_code, reason = "Release CGImageSource")]
        // Safety: `p` was returned by `CGImageSourceCreateWithData`.
        unsafe {
            CFRelease(p.cast_const());
        }
    });

    #[expect(unsafe_code, reason = "Create mutable CFData for PNG destination")]
    // Safety: Null allocator uses the default CoreFoundation allocator.
    let cf_out = unsafe { CFDataCreateMutable(ptr::null(), 0) };
    if cf_out.is_null() {
        return None;
    }
    let _out_guard = DropGuard::new(cf_out, |p| {
        #[expect(unsafe_code, reason = "Release output CFMutableData")]
        // Safety: `p` was returned by `CFDataCreateMutable`.
        unsafe {
            CFRelease(p.cast_const());
        }
    });

    #[expect(unsafe_code, reason = "Create public.png CFString UTI")]
    // Safety: Static zero-ended UTF-8 literal.
    let png_uti = unsafe {
        CFStringCreateWithCString(
            ptr::null(),
            c"public.png".as_ptr(),
            K_CF_STRING_ENCODING_UTF8,
        )
    };
    if png_uti.is_null() {
        return None;
    }
    let _uti_guard = DropGuard::new(png_uti, |p| {
        #[expect(unsafe_code, reason = "Release public.png CFString")]
        // Safety: `p` was returned by `CFStringCreateWithCString`.
        unsafe {
            CFRelease(p);
        }
    });

    #[expect(unsafe_code, reason = "Create PNG CGImageDestination")]
    // Safety: `cf_out` and `png_uti` are valid CoreFoundation references.
    let dst = unsafe { CGImageDestinationCreateWithData(cf_out, png_uti, 1, ptr::null()) };
    if dst.is_null() {
        return None;
    }
    let _dst_guard = DropGuard::new(dst, |p| {
        #[expect(unsafe_code, reason = "Release CGImageDestination")]
        // Safety: `p` was returned by `CGImageDestinationCreateWithData`.
        unsafe {
            CFRelease(p.cast_const());
        }
    });

    #[expect(unsafe_code, reason = "Copy first image frame to PNG destination")]
    // Safety: `dst` and `src` are valid ImageIO references.
    unsafe {
        CGImageDestinationAddImageFromSource(dst, src, 0, ptr::null());
    }
    #[expect(unsafe_code, reason = "Finalize PNG encoding")]
    // Safety: `dst` is valid and has one image added.
    let finalized = unsafe { CGImageDestinationFinalize(dst) };
    if !finalized {
        return None;
    }

    #[expect(unsafe_code, reason = "Read encoded PNG byte length")]
    // Safety: `cf_out` is a valid CFDataRef.
    let out_len = unsafe { CFDataGetLength(cf_out.cast_const()) };
    let len = usize::try_from(out_len).ok()?;
    if len == 0 {
        return None;
    }
    #[expect(unsafe_code, reason = "Read encoded PNG byte pointer")]
    // Safety: `cf_out` is a valid non-empty CFDataRef.
    let ptr = unsafe { CFDataGetBytePtr(cf_out.cast_const()) };
    if ptr.is_null() {
        return None;
    }
    #[expect(unsafe_code, reason = "Copy encoded PNG bytes")]
    // Safety: `ptr` is valid for `len` bytes while `cf_out` is alive.
    let slice = unsafe { slice::from_raw_parts(ptr, len) };
    Some(slice.to_vec())
}

pub(super) fn sequence_number() -> u64 {
    with_autorelease_pool(|| {
        let pb = general_pasteboard();
        if pb.is_null() {
            return 0;
        }
        let count = send_isize0(pb, c"changeCount");
        u64::try_from(count.max(0)).unwrap_or(0)
    })
}

pub(super) fn probe_clipboard() -> ClipboardProbe {
    with_autorelease_pool(|| {
        let pb = general_pasteboard();
        if pb.is_null() {
            return ClipboardProbe::Busy;
        }
        let types = send_ptr0(pb, c"types");
        if types.is_null() {
            return ClipboardProbe::Unsupported;
        }
        let mut formats = ClipboardFormatSet::EMPTY;
        if nsarray_contains(types, "public.utf8-plain-text") {
            formats.insert(ClipboardFormat::Text);
        }
        if nsarray_contains(types, "public.html") {
            formats.insert(ClipboardFormat::Html);
        }
        if nsarray_contains(types, "public.rtf") {
            formats.insert(ClipboardFormat::Rtf);
        }
        if nsarray_contains(types, "public.png") || nsarray_contains(types, "public.tiff") {
            formats.insert(ClipboardFormat::Image);
        }
        if formats.is_empty() {
            return ClipboardProbe::Unsupported;
        }
        let concealed = nsarray_contains(types, "org.nspasteboard.ConcealedType")
            || nsarray_contains(types, "org.nspasteboard.TransientType")
            || nsarray_contains(types, "org.nspasteboard.AutoGeneratedType");
        let sensitivity = if concealed {
            ClipboardSensitivity::Concealed
        } else {
            ClipboardSensitivity::Normal
        };
        ClipboardProbe::Ready {
            formats,
            sensitivity,
        }
    })
}

pub(super) fn read_format(format: ClipboardFormat) -> Option<Vec<u8>> {
    with_autorelease_pool(|| {
        let pb = general_pasteboard();
        if pb.is_null() {
            return None;
        }
        match format {
            ClipboardFormat::Text => {
                let utf8_type = nsstring_from_str("public.utf8-plain-text");
                if utf8_type.is_null() {
                    return None;
                }
                let ns_str = send_ptr1(pb, c"stringForType:", utf8_type);
                let text = str_from_nsstring(ns_str)?;
                Some(normalize_to_lf(&text).into_bytes())
            }
            ClipboardFormat::Html => {
                let raw = read_data_for_type(pb, "public.html")?;
                let text = String::from_utf8_lossy(&raw);
                Some(normalize_to_lf(&text).into_bytes())
            }
            ClipboardFormat::Rtf => read_data_for_type(pb, "public.rtf"),
            ClipboardFormat::Image => {
                if let Some(png) = read_data_for_type(pb, "public.png") {
                    return Some(png);
                }
                let tiff = read_data_for_type(pb, "public.tiff")?;
                imageio_to_png(&tiff)
            }
        }
    })
}

fn uti_for_format(format: ClipboardFormat) -> &'static str {
    match format {
        ClipboardFormat::Text => "public.utf8-plain-text",
        ClipboardFormat::Html => "public.html",
        ClipboardFormat::Rtf => "public.rtf",
        ClipboardFormat::Image => "public.png",
    }
}

fn format_from_uti(uti: &str) -> Option<ClipboardFormat> {
    match uti {
        "public.utf8-plain-text" => Some(ClipboardFormat::Text),
        "public.html" => Some(ClipboardFormat::Html),
        "public.rtf" => Some(ClipboardFormat::Rtf),
        "public.png" => Some(ClipboardFormat::Image),
        _ => None,
    }
}

extern "C" fn provide_data_for_type(
    this: *mut c_void,
    _cmd: *mut c_void,
    _pasteboard: *mut c_void,
    item: *mut c_void,
    ns_type: *mut c_void,
) {
    with_autorelease_pool(|| {
        let Some(uti) = str_from_nsstring(ns_type) else {
            return;
        };
        let Some(format) = format_from_uti(&uti) else {
            return;
        };
        let key = this.expose_provenance();
        let ctx = PROVIDERS
            .lock()
            .ok()
            .and_then(|map| map.get(&key).map(|c| (c.generation, c.engine.upgrade())));
        let Some((generation, Some(engine))) = ctx else {
            return;
        };
        let Some(bytes) = engine.fetch_remote_format(generation, format, MAIN_THREAD_FETCH_TIMEOUT)
        else {
            return;
        };
        let wrote = match format {
            ClipboardFormat::Text => {
                let text = String::from_utf8_lossy(&bytes);
                let ns_str = nsstring_from_str(&text);
                !ns_str.is_null() && send_bool2(item, c"setString:forType:", ns_str, ns_type)
            }
            ClipboardFormat::Html | ClipboardFormat::Rtf | ClipboardFormat::Image => {
                let ns_data = nsdata_from_bytes(&bytes);
                !ns_data.is_null() && send_bool2(item, c"setData:forType:", ns_data, ns_type)
            }
        };
        if wrote {
            engine.record_promised_seq(generation, sequence_number());
        }
    });
}

extern "C" fn finished_with_data_provider(
    this: *mut c_void,
    _cmd: *mut c_void,
    _pasteboard: *mut c_void,
) {
    let key = this.expose_provenance();
    let removed = PROVIDERS.lock().ok().and_then(|mut map| map.remove(&key));
    if let Some(ctx) = removed
        && let Some(engine) = ctx.engine.upgrade()
    {
        engine.on_remote_lost(ctx.generation);
    }
}

fn provider_class() -> *mut c_void {
    let raw = *PROVIDER_CLASS.get_or_init(|| {
        let super_cls = get_class(c"NSObject");
        if super_cls.is_null() {
            return 0;
        }
        #[expect(
            unsafe_code,
            reason = "Allocate custom Objective-C pasteboard data provider class"
        )]
        // Safety: `super_cls` is `NSObject` and class name is unique.
        let cls =
            unsafe { objc_allocateClassPair(super_cls, c"LanpadPasteboardProvider".as_ptr(), 0) };
        if cls.is_null() {
            return get_class(c"LanpadPasteboardProvider").expose_provenance();
        }
        let provide_sel = get_sel(c"pasteboard:item:provideDataForType:");
        #[expect(
            clippy::as_conversions,
            reason = "Objective-C class_addMethod expects an untyped IMP pointer"
        )]
        let provide_imp = provide_data_for_type as *const c_void;
        #[expect(
            unsafe_code,
            reason = "Register pasteboard:item:provideDataForType: method"
        )]
        // Safety: Function signature matches Objective-C type encoding `v@:@@@`.
        let _ = unsafe { class_addMethod(cls, provide_sel, provide_imp, c"v@:@@@".as_ptr()) };

        let finish_sel = get_sel(c"pasteboardFinishedWithDataProvider:");
        #[expect(
            clippy::as_conversions,
            reason = "Objective-C class_addMethod expects an untyped IMP pointer"
        )]
        let finish_imp = finished_with_data_provider as *const c_void;
        #[expect(
            unsafe_code,
            reason = "Register pasteboardFinishedWithDataProvider: method"
        )]
        // Safety: Function signature matches Objective-C type encoding `v@:@`.
        let _ = unsafe { class_addMethod(cls, finish_sel, finish_imp, c"v@:@".as_ptr()) };

        #[expect(
            unsafe_code,
            reason = "Finalize custom Objective-C pasteboard data provider class"
        )]
        // Safety: `cls` was allocated by `objc_allocateClassPair`.
        unsafe {
            objc_registerClassPair(cls);
        }
        cls.expose_provenance()
    });
    if raw == 0 { ptr::null_mut() } else { ptr::with_exposed_provenance_mut(raw) }
}

extern "C" fn install_promise_on_main(ctx: *mut c_void) {
    #[expect(unsafe_code, reason = "Reclaim PromiseJob passed via dispatch_async_f")]
    // Safety: `ctx` was produced by `Box::into_raw(Box::new(PromiseJob))`.
    let job = unsafe { Box::from_raw(ctx.cast::<PromiseJob>()) };
    with_autorelease_pool(|| {
        let Some(seq) = install_promise_now(job.offer, &job.engine) else {
            job.engine.clear_promise_pending(job.offer.generation);
            return;
        };
        job.engine.record_promised_seq(job.offer.generation, seq);
    });
}

fn install_promise_now(offer: ClipboardOffer, engine: &Arc<ClipboardEngine>) -> Option<u64> {
    let pb = general_pasteboard();
    let provider_cls = provider_class();
    let item_cls = get_class(c"NSPasteboardItem");
    let array_cls = get_class(c"NSMutableArray");
    if pb.is_null() || provider_cls.is_null() || item_cls.is_null() || array_cls.is_null() {
        return None;
    }

    let provider_alloc = send_ptr0(provider_cls, c"alloc");
    let provider = send_ptr0(provider_alloc, c"init");
    let item_alloc = send_ptr0(item_cls, c"alloc");
    let item = send_ptr0(item_alloc, c"init");
    let types = send_ptr0(array_cls, c"array");
    if provider.is_null() || item.is_null() || types.is_null() {
        if !provider.is_null() {
            send_void0(provider, c"release");
        }
        if !item.is_null() {
            send_void0(item, c"release");
        }
        return None;
    }

    for format in offer.formats.to_vec() {
        let uti = nsstring_from_str(uti_for_format(format));
        if !uti.is_null() {
            let _ = send_ptr1(types, c"addObject:", uti);
        }
    }

    let key = provider.expose_provenance();
    if let Ok(mut map) = PROVIDERS.lock() {
        map.insert(
            key,
            ProviderContext {
                generation: offer.generation,
                engine: Arc::downgrade(engine),
            },
        );
    }

    let promised = send_bool2(item, c"setDataProvider:forTypes:", provider, types);
    if !promised {
        if let Ok(mut map) = PROVIDERS.lock() {
            let _ = map.remove(&key);
        }
        send_void0(provider, c"release");
        send_void0(item, c"release");
        return None;
    }

    if offer.sensitivity == ClipboardSensitivity::Concealed {
        let empty = nsdata_from_bytes(&[]);
        let concealed_type = nsstring_from_str("org.nspasteboard.ConcealedType");
        if !empty.is_null() && !concealed_type.is_null() {
            let _ = send_bool2(item, c"setData:forType:", empty, concealed_type);
        }
    }

    let _ = send_isize0(pb, c"clearContents");
    let objects = send_ptr1(get_class(c"NSArray"), c"arrayWithObject:", item);
    let ok = !objects.is_null() && send_bool1(pb, c"writeObjects:", objects);
    send_void0(provider, c"release");
    send_void0(item, c"release");

    if !ok {
        if let Ok(mut map) = PROVIDERS.lock() {
            let _ = map.remove(&key);
        }
        return None;
    }
    let count = send_isize0(pb, c"changeCount");
    Some(u64::try_from(count.max(0)).unwrap_or(0))
}

pub(super) fn promise_remote(offer: ClipboardOffer, engine: Arc<ClipboardEngine>) {
    let ctx = Box::into_raw(Box::new(PromiseJob { offer, engine })).cast::<c_void>();
    #[expect(
        unsafe_code,
        reason = "Dispatch NSPasteboard promise registration onto main queue"
    )]
    // Safety: `_dispatch_main_q` is the global main queue and `ctx` is reclaimed by
    // `install_promise_on_main`.
    unsafe {
        dispatch_async_f(&raw const _dispatch_main_q, ctx, install_promise_on_main);
    }
}
