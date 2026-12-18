use std::ffi::c_void;
use std::mem::DropGuard;
use std::sync::OnceLock;
use std::{mem, ptr, slice};

use super::protocol::{MAX_CLIPBOARD_BYTES, cf_dib_to_png};

const GMEM_MOVEABLE: u32 = 0x0002;
const STREAM_SEEK_CUR: u32 = 1;
const PIXEL_FORMAT_32BPP_ARGB: i32 = 0x0026_200a;
const IMAGE_LOCK_MODE_READ: u32 = 0x0001;

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

// `image/png` encoder class identifier
// `{557CF406-1A04-11D3-9A73-0000F81EF32E}`.
static CLSID_ENCODER_PNG: Guid = Guid {
    data1: 0x557c_f406,
    data2: 0x1a04,
    data3: 0x11d3,
    data4: [0x9a, 0x73, 0x00, 0x00, 0xf8, 0x1e, 0xf3, 0x2e],
};

#[repr(C)]
struct GdiplusStartupInput {
    gdiplus_version: u32,
    debug_event_callback: *const c_void,
    suppress_background_thread: i32,
    suppress_external_codecs: i32,
}

#[repr(C)]
struct GpRect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

#[repr(C)]
struct BitmapData {
    width: u32,
    height: u32,
    stride: i32,
    pixel_format: i32,
    scan0: *mut c_void,
    reserved: usize,
}

#[expect(unsafe_code, reason = "Win32 kernel32 global memory bindings for GDI+")]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
    fn GlobalLock(h_mem: *mut c_void) -> *mut c_void;
    fn GlobalUnlock(h_mem: *mut c_void) -> i32;
    fn GlobalFree(h_mem: *mut c_void) -> *mut c_void;
    fn GlobalSize(h_mem: *mut c_void) -> usize;
}

#[expect(unsafe_code, reason = "Win32 ole32 stream bindings for GDI+")]
#[link(name = "ole32")]
unsafe extern "system" {
    fn CreateStreamOnHGlobal(
        h_global: *mut c_void,
        delete_on_release: i32,
        ppstm: *mut *mut c_void,
    ) -> i32;
    fn GetHGlobalFromStream(pstm: *mut c_void, phglobal: *mut *mut c_void) -> i32;
}

#[expect(unsafe_code, reason = "Win32 GDI+ flat C API bindings for PNG and DIB")]
#[link(name = "gdiplus")]
unsafe extern "system" {
    fn GdiplusStartup(
        token: *mut usize,
        input: *const GdiplusStartupInput,
        output: *mut c_void,
    ) -> i32;
    fn GdipCreateBitmapFromGdiDib(
        gdi_bitmap_info: *const c_void,
        gdi_bitmap_data: *mut c_void,
        bitmap: *mut *mut c_void,
    ) -> i32;
    fn GdipCreateBitmapFromStream(stream: *mut c_void, bitmap: *mut *mut c_void) -> i32;
    fn GdipSaveImageToStream(
        image: *mut c_void,
        stream: *mut c_void,
        clsid_encoder: *const Guid,
        encoder_params: *const c_void,
    ) -> i32;
    fn GdipGetImageWidth(image: *mut c_void, width: *mut u32) -> i32;
    fn GdipGetImageHeight(image: *mut c_void, height: *mut u32) -> i32;
    fn GdipBitmapLockBits(
        bitmap: *mut c_void,
        rect: *const GpRect,
        flags: u32,
        format: i32,
        locked_bitmap_data: *mut BitmapData,
    ) -> i32;
    fn GdipBitmapUnlockBits(bitmap: *mut c_void, locked_bitmap_data: *mut BitmapData) -> i32;
    fn GdipDisposeImage(image: *mut c_void) -> i32;
}

static GDIPLUS_TOKEN: OnceLock<usize> = OnceLock::new();

fn ensure_gdiplus() -> bool {
    let token = *GDIPLUS_TOKEN.get_or_init(|| {
        let input = GdiplusStartupInput {
            gdiplus_version: 1,
            debug_event_callback: ptr::null(),
            suppress_background_thread: 0,
            suppress_external_codecs: 0,
        };
        let mut out_token: usize = 0;
        #[expect(unsafe_code, reason = "Initialize GDI+ runtime once per process")]
        // Safety: `input` and `out_token` are valid stack values.
        let status =
            unsafe { GdiplusStartup(&raw mut out_token, &raw const input, ptr::null_mut()) };
        if status == 0 { out_token.max(1) } else { 0 }
    });
    token != 0
}

fn release_com_stream(stream: *mut c_void) {
    if stream.is_null() {
        return;
    }
    #[expect(unsafe_code, reason = "Read IUnknown vtable pointer from IStream")]
    // Safety: `stream` is a valid `IStream` interface pointer.
    let vtable = unsafe { *stream.cast::<*const *const c_void>() };
    if vtable.is_null() {
        return;
    }
    #[expect(
        unsafe_code,
        reason = "Read IUnknown::Release slot from IStream vtable"
    )]
    // Safety: Slot 2 is `IUnknown::Release` on every `IUnknown` vtable.
    let release_ptr = unsafe { *vtable.add(2) };
    #[expect(unsafe_code, reason = "Cast IUnknown::Release function pointer")]
    // Safety: Matches `ULONG (__stdcall *)(IUnknown *)`.
    let release_fn: unsafe extern "system" fn(*mut c_void) -> u32 =
        unsafe { mem::transmute(release_ptr) };
    #[expect(unsafe_code, reason = "Release IStream reference")]
    // Safety: Pairs with `CreateStreamOnHGlobal`.
    unsafe {
        let _ = release_fn(stream);
    }
}

fn create_memory_stream(initial: Option<&[u8]>) -> Option<*mut c_void> {
    let h_mem = if let Some(bytes) = initial {
        if bytes.is_empty() {
            return None;
        }
        #[expect(unsafe_code, reason = "Allocate HGLOBAL for GDI+ input stream")]
        // Safety: Standard Win32 `GlobalAlloc` call.
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) };
        if handle.is_null() {
            return None;
        }
        #[expect(unsafe_code, reason = "Lock HGLOBAL for copying image bytes")]
        // Safety: `handle` came from `GlobalAlloc`.
        let dst = unsafe { GlobalLock(handle) }.cast::<u8>();
        if dst.is_null() {
            #[expect(unsafe_code, reason = "Free HGLOBAL after GlobalLock failure")]
            // Safety: `handle` is not owned by any stream.
            unsafe {
                let _ = GlobalFree(handle);
            }
            return None;
        }
        #[expect(unsafe_code, reason = "Copy image bytes into HGLOBAL")]
        // Safety: `dst` has size `bytes.len()` and does not overlap `bytes`.
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
        }
        #[expect(unsafe_code, reason = "Unlock HGLOBAL after copying image bytes")]
        // Safety: Matches `GlobalLock`.
        unsafe {
            let _ = GlobalUnlock(handle);
        }
        handle
    } else {
        ptr::null_mut()
    };

    let mut stream: *mut c_void = ptr::null_mut();
    #[expect(unsafe_code, reason = "Create COM IStream backed by HGLOBAL")]
    // Safety: `stream` out-pointer is valid; `delete_on_release = 1` frees `h_mem`.
    let hr = unsafe { CreateStreamOnHGlobal(h_mem, 1, &raw mut stream) };
    if hr != 0 || stream.is_null() {
        if !h_mem.is_null() {
            #[expect(unsafe_code, reason = "Free HGLOBAL on CreateStreamOnHGlobal failure")]
            // Safety: Stream creation failed so ownership stayed with caller.
            unsafe {
                let _ = GlobalFree(h_mem);
            }
        }
        return None;
    }
    Some(stream)
}

fn stream_logical_len(stream: *mut c_void) -> Option<usize> {
    if stream.is_null() {
        return None;
    }
    #[expect(unsafe_code, reason = "Read IStream vtable pointer")]
    // Safety: `stream` is a valid `IStream` interface pointer.
    let vtable = unsafe { *stream.cast::<*const *const c_void>() };
    if vtable.is_null() {
        return None;
    }
    #[expect(unsafe_code, reason = "Read IStream::Seek slot from vtable")]
    // Safety: Slot 5 is `IStream::Seek` on every Windows `IStream` vtable.
    let seek_ptr = unsafe { *vtable.add(5) };
    #[expect(unsafe_code, reason = "Cast IStream::Seek function pointer")]
    // Safety: Matches `HRESULT (__stdcall *)(IStream *, i64, u32, *mut u64)`.
    let seek_fn: unsafe extern "system" fn(*mut c_void, i64, u32, *mut u64) -> i32 =
        unsafe { mem::transmute(seek_ptr) };
    let mut pos: u64 = 0;
    #[expect(unsafe_code, reason = "Query logical written length via IStream::Seek")]
    // Safety: `stream` and `pos` out-pointer are valid.
    let hr = unsafe { seek_fn(stream, 0, STREAM_SEEK_CUR, &raw mut pos) };
    if hr != 0 {
        return None;
    }
    usize::try_from(pos).ok()
}

fn read_stream_bytes(stream: *mut c_void) -> Option<Vec<u8>> {
    let logical_len = stream_logical_len(stream)?;
    if logical_len == 0 || logical_len > MAX_CLIPBOARD_BYTES {
        return None;
    }
    let mut h_global: *mut c_void = ptr::null_mut();
    #[expect(unsafe_code, reason = "Fetch backing HGLOBAL from COM IStream")]
    // Safety: `stream` is a valid `HGLOBAL`-backed `IStream`.
    let hr = unsafe { GetHGlobalFromStream(stream, &raw mut h_global) };
    if hr != 0 || h_global.is_null() {
        return None;
    }
    #[expect(unsafe_code, reason = "Query backing HGLOBAL byte length")]
    // Safety: `h_global` came from `GetHGlobalFromStream`.
    let alloc_len = unsafe { GlobalSize(h_global) };
    if alloc_len < logical_len {
        return None;
    }
    #[expect(unsafe_code, reason = "Lock backing HGLOBAL to copy encoded bytes")]
    // Safety: `h_global` is valid while `stream` is alive.
    let raw = unsafe { GlobalLock(h_global) }.cast::<u8>();
    if raw.is_null() {
        return None;
    }
    #[expect(unsafe_code, reason = "Copy exact written bytes from backing HGLOBAL")]
    // Safety: `raw` is valid for `logical_len <= alloc_len` bytes while locked.
    let out = unsafe { slice::from_raw_parts(raw, logical_len) }.to_vec();
    #[expect(unsafe_code, reason = "Unlock backing HGLOBAL")]
    // Safety: Matches `GlobalLock`.
    unsafe {
        let _ = GlobalUnlock(h_global);
    }
    Some(out)
}

fn dib_pixel_offset(dib: &[u8]) -> Option<usize> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = usize::try_from(u32::from_le_bytes(dib[0..4].try_into().ok()?)).ok()?;
    if header_size < 40 || dib.len() < header_size {
        return None;
    }
    let bit_count = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
    let clr_used = usize::try_from(u32::from_le_bytes(dib[32..36].try_into().ok()?)).ok()?;
    let extra = if compression == 3 && header_size == 40 {
        12
    } else if bit_count <= 8 {
        let colors = if clr_used == 0 {
            1_usize.checked_shl(u32::from(bit_count))?
        } else {
            clr_used
        };
        colors.checked_mul(4)?
    } else {
        clr_used.checked_mul(4)?
    };
    let offset = header_size.checked_add(extra)?;
    (offset < dib.len()).then_some(offset)
}

pub(super) fn dib_to_png(dib: &[u8]) -> Option<Vec<u8>> {
    if ensure_gdiplus()
        && let Some(png) = dib_to_png_gdiplus(dib)
    {
        return Some(png);
    }
    cf_dib_to_png(dib)
}

fn dib_to_png_gdiplus(dib: &[u8]) -> Option<Vec<u8>> {
    let pixel_offset = dib_pixel_offset(dib)?;
    let mut bitmap: *mut c_void = ptr::null_mut();
    let header_ptr = dib.as_ptr().cast::<c_void>();
    let pixels_ptr = dib
        .get(pixel_offset..)?
        .as_ptr()
        .cast_mut()
        .cast::<c_void>();
    #[expect(unsafe_code, reason = "Wrap CF_DIB bytes into GDI+ bitmap")]
    // Safety: `header_ptr` and `pixels_ptr` stay valid for the lifetime of `dib`.
    let st = unsafe { GdipCreateBitmapFromGdiDib(header_ptr, pixels_ptr, &raw mut bitmap) };
    if st != 0 || bitmap.is_null() {
        return None;
    }
    let _bmp_guard = DropGuard::new(bitmap, |b| {
        #[expect(unsafe_code, reason = "Dispose GDI+ bitmap")]
        // Safety: `b` came from `GdipCreateBitmapFromGdiDib`.
        unsafe {
            let _ = GdipDisposeImage(b);
        }
    });

    let stream = create_memory_stream(None)?;
    let _stm_guard = DropGuard::new(stream, release_com_stream);
    #[expect(unsafe_code, reason = "Encode GDI+ bitmap to compressed PNG stream")]
    // Safety: `bitmap`, `stream`, and `CLSID_ENCODER_PNG` are valid.
    let save_st =
        unsafe { GdipSaveImageToStream(bitmap, stream, &raw const CLSID_ENCODER_PNG, ptr::null()) };
    if save_st != 0 {
        return None;
    }
    read_stream_bytes(stream)
}

pub(super) fn png_to_dib(png: &[u8]) -> Option<Vec<u8>> {
    if !ensure_gdiplus() {
        return None;
    }
    let stream = create_memory_stream(Some(png))?;
    let _stm_guard = DropGuard::new(stream, release_com_stream);

    let mut bitmap: *mut c_void = ptr::null_mut();
    #[expect(unsafe_code, reason = "Decode PNG bytes into GDI+ bitmap")]
    // Safety: `stream` is a valid `IStream` containing `png`.
    let st = unsafe { GdipCreateBitmapFromStream(stream, &raw mut bitmap) };
    if st != 0 || bitmap.is_null() {
        return None;
    }
    let _bmp_guard = DropGuard::new(bitmap, |b| {
        #[expect(unsafe_code, reason = "Dispose decoded GDI+ bitmap")]
        // Safety: `b` came from `GdipCreateBitmapFromStream`.
        unsafe {
            let _ = GdipDisposeImage(b);
        }
    });

    let mut width_u32: u32 = 0;
    let mut height_u32: u32 = 0;
    #[expect(unsafe_code, reason = "Query decoded PNG width")]
    // Safety: `bitmap` and `width_u32` are valid.
    let w_st = unsafe { GdipGetImageWidth(bitmap, &raw mut width_u32) };
    #[expect(unsafe_code, reason = "Query decoded PNG height")]
    // Safety: `bitmap` and `height_u32` are valid.
    let h_st = unsafe { GdipGetImageHeight(bitmap, &raw mut height_u32) };
    if w_st != 0 || h_st != 0 || width_u32 == 0 || height_u32 == 0 {
        return None;
    }

    let width = usize::try_from(width_u32).ok()?;
    let height = usize::try_from(height_u32).ok()?;
    let width_i32 = i32::try_from(width_u32).ok()?;
    let height_i32 = i32::try_from(height_u32).ok()?;
    let row_bytes = width.checked_mul(4)?;
    let pixel_bytes = row_bytes.checked_mul(height)?;
    let total_bytes = 40_usize.checked_add(pixel_bytes)?;
    if total_bytes > MAX_CLIPBOARD_BYTES {
        return None;
    }

    let rect = GpRect {
        x: 0,
        y: 0,
        width: width_i32,
        height: height_i32,
    };
    let mut locked = BitmapData {
        width: 0,
        height: 0,
        stride: 0,
        pixel_format: 0,
        scan0: ptr::null_mut(),
        reserved: 0,
    };
    #[expect(unsafe_code, reason = "Lock decoded bitmap pixels as 32bpp BGRA")]
    // Safety: `bitmap`, `rect`, and `locked` are valid.
    let lock_st = unsafe {
        GdipBitmapLockBits(
            bitmap,
            &raw const rect,
            IMAGE_LOCK_MODE_READ,
            PIXEL_FORMAT_32BPP_ARGB,
            &raw mut locked,
        )
    };
    if lock_st != 0 || locked.scan0.is_null() {
        return None;
    }
    let _unlock_guard = DropGuard::new((bitmap, &raw mut locked), |(b, data_ptr)| {
        #[expect(unsafe_code, reason = "Unlock decoded GDI+ bitmap bits")]
        // Safety: Matches `GdipBitmapLockBits` above.
        unsafe {
            let _ = GdipBitmapUnlockBits(b, data_ptr);
        }
    });

    let mut dib = Vec::with_capacity(total_bytes);
    dib.extend_from_slice(&40_u32.to_le_bytes());
    dib.extend_from_slice(&width_i32.to_le_bytes());
    dib.extend_from_slice(&height_i32.to_le_bytes());
    dib.extend_from_slice(&1_u16.to_le_bytes());
    dib.extend_from_slice(&32_u16.to_le_bytes());
    dib.extend_from_slice(&0_u32.to_le_bytes());
    let img_size = u32::try_from(pixel_bytes).ok()?;
    dib.extend_from_slice(&img_size.to_le_bytes());
    dib.extend_from_slice(&0_i32.to_le_bytes());
    dib.extend_from_slice(&0_i32.to_le_bytes());
    dib.extend_from_slice(&0_u32.to_le_bytes());
    dib.extend_from_slice(&0_u32.to_le_bytes());

    let stride = isize::try_from(locked.stride).ok()?;
    let base = locked.scan0.cast::<u8>();
    for y in (0..height).rev() {
        let row_offset = isize::try_from(y).ok()?.checked_mul(stride)?;
        #[expect(unsafe_code, reason = "Compute locked GDI+ scanline pointer")]
        // Safety: `y < height` stays inside the locked `width x height` image buffer.
        let row_ptr = unsafe { base.offset(row_offset) };
        #[expect(unsafe_code, reason = "Read locked GDI+ scanline bytes")]
        // Safety: `row_bytes == width * 4` fits within `abs(stride)`.
        let row = unsafe { slice::from_raw_parts(row_ptr, row_bytes) };
        dib.extend_from_slice(row);
    }
    Some(dib)
}
