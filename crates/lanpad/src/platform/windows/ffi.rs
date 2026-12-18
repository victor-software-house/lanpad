use std::ffi::{CStr, OsStr, c_void};
use std::os::windows::ffi::OsStrExt as _;
use std::time::Duration;
use std::{iter, process, ptr, thread};

use lanpad_protocol::keymap::hid_to_ps2_scancode;
use lanpad_protocol::protocol::MouseButton;
use lanpad_protocol::topology::Rect;
use lanpad_session::driver::ButtonState;

#[derive(Clone, Copy)]
pub(super) enum KeyDirection {
    Down,
    Up,
}

pub(super) const PT_TOUCHPAD: u32 = 5;
pub(super) const POINTER_FEEDBACK_NONE: u32 = 3;
pub(super) const SDCO_PHYSICAL_SIZE: u32 = 0x1;
pub(super) const POINTER_FLAG_NONE: u32 = 0x0000_0000;
pub(super) const POINTER_FLAG_INRANGE: u32 = 0x0000_0002;
pub(super) const POINTER_FLAG_INCONTACT: u32 = 0x0000_0004;
pub(super) const POINTER_FLAG_FIRSTBUTTON: u32 = 0x0000_0010;
pub(super) const POINTER_FLAG_PRIMARY: u32 = 0x0000_2000;
pub(super) const POINTER_FLAG_CONFIDENCE: u32 = 0x0000_4000;
pub(super) const POINTER_FLAG_DOWN: u32 = 0x0001_0000;
pub(super) const POINTER_FLAG_UPDATE: u32 = 0x0002_0000;
pub(super) const POINTER_FLAG_UP: u32 = 0x0004_0000;

pub(super) const POINTER_CHANGE_NONE: u32 = 0;
pub(super) const POINTER_CHANGE_FIRSTBUTTON_DOWN: u32 = 1;
pub(super) const POINTER_CHANGE_FIRSTBUTTON_UP: u32 = 2;

const INPUT_MOUSE: u32 = 0;
const INPUT_KEYBOARD: u32 = 1;
const KEYEVENTF_EXTENDEDKEY: u32 = 0x0001;
const KEYEVENTF_KEYUP: u32 = 0x0002;
const KEYEVENTF_SCANCODE: u32 = 0x0008;

const MOUSEEVENTF_MOVE: u32 = 0x0001;
const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
const MOUSEEVENTF_LEFTUP: u32 = 0x0004;
const MOUSEEVENTF_RIGHTDOWN: u32 = 0x0008;
const MOUSEEVENTF_RIGHTUP: u32 = 0x0010;
const MOUSEEVENTF_MIDDLEDOWN: u32 = 0x0020;
const MOUSEEVENTF_MIDDLEUP: u32 = 0x0040;
const MOUSEEVENTF_XDOWN: u32 = 0x0080;
const MOUSEEVENTF_XUP: u32 = 0x0100;
const MOUSEEVENTF_WHEEL: u32 = 0x0800;
const MOUSEEVENTF_HWHEEL: u32 = 0x1000;
const XBUTTON1: u32 = 0x0001;
const XBUTTON2: u32 = 0x0002;

const DESKTOP_ALL: u32 = 0x01ff;
const UOI_NAME: i32 = 2;
const DPI_AWARENESS_PER_MONITOR_V2: isize = -4;

#[repr(C)]
pub(super) struct SyntheticDeviceParams {
    pub(super) pointer_mode: u32,
    pub(super) max_count: u32,
    pub(super) feedback_mode: u32,
    pub(super) h_monitor: *mut c_void,
    pub(super) device_width: u32,
    pub(super) device_height: u32,
    pub(super) options: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct Point {
    pub(super) x: i32,
    pub(super) y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct WinRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct PointerRecord {
    pub(super) pointer_mode: u32,
    pub(super) pointer_id: u32,
    pub(super) frame_id: u32,
    pub(super) pointer_flags: u32,
    pub(super) source_device: *mut c_void,
    pub(super) hwnd_target: *mut c_void,
    pub(super) pt_pixel_location: Point,
    pub(super) pt_himetric_location: Point,
    pub(super) pt_pixel_location_raw: Point,
    pub(super) pt_himetric_location_raw: Point,
    pub(super) dw_time: u32,
    pub(super) history_count: u32,
    pub(super) wheel_delta: i32,
    pub(super) dw_key_states: u32,
    pub(super) performance_count: u64,
    pub(super) button_change: u32,
}

impl Default for PointerRecord {
    fn default() -> Self {
        Self {
            pointer_mode: PT_TOUCHPAD,
            pointer_id: 0,
            frame_id: 0,
            pointer_flags: POINTER_FLAG_NONE,
            source_device: ptr::null_mut(),
            hwnd_target: ptr::null_mut(),
            pt_pixel_location: Point::default(),
            pt_himetric_location: Point::default(),
            pt_pixel_location_raw: Point::default(),
            pt_himetric_location_raw: Point::default(),
            dw_time: 0,
            history_count: 0,
            wheel_delta: 0,
            dw_key_states: 0,
            performance_count: 0,
            button_change: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct PointerTouchRecord {
    pub(super) pointer: PointerRecord,
    pub(super) touch_flags: u32,
    pub(super) touch_mask: u32,
    pub(super) rc_contact: WinRect,
    pub(super) rc_contact_raw: WinRect,
    pub(super) orientation: u32,
    pub(super) pressure: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct PointerInputUnion {
    pub(super) pointer_mode: u32,
    pub(super) _pad: u32,
    pub(super) touch: PointerTouchRecord,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MouseInput {
    dx: i32,
    dy: i32,
    wheel_or_xbutton: u32,
    dw_flags: u32,
    time: u32,
    extra: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct KeybdInput {
    w_vk: u16,
    w_scan: u16,
    dw_flags: u32,
    time: u32,
    extra: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
union InputUnion {
    mi: MouseInput,
    ki: KeybdInput,
    _pad: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Input {
    event_class: u32,
    u: InputUnion,
}

pub(super) type CreateSynthFn =
    unsafe extern "system" fn(*const SyntheticDeviceParams) -> *mut c_void;
pub(super) type InjectSynthFn =
    unsafe extern "system" fn(*mut c_void, *const PointerInputUnion, u32) -> i32;
pub(super) type DestroySynthFn = unsafe extern "system" fn(*mut c_void);

#[expect(unsafe_code, reason = "Win32 kernel32 dynamic lookup, events, and QPC")]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryA(name: *const i8) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, proc_name: *const i8) -> *mut c_void;
    fn QueryPerformanceCounter(lp_performance_count: *mut i64) -> i32;
    fn QueryPerformanceFrequency(lp_frequency: *mut i64) -> i32;
    fn CreateEventW(
        attrs: *mut c_void,
        manual_reset: i32,
        initial_state: i32,
        name: *const u16,
    ) -> *mut c_void;
    fn WaitForSingleObject(handle: *mut c_void, millis: u32) -> u32;
    fn CloseHandle(handle: *mut c_void) -> i32;
}

#[expect(unsafe_code, reason = "Win32 user32 desktop, cursor, and SendInput")]
#[link(name = "user32")]
unsafe extern "system" {
    fn SetProcessDpiAwarenessContext(value: isize) -> i32;
    fn SetCursorPos(x: i32, y: i32) -> i32;
    fn GetCursorPos(pt: *mut Point) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn SendInput(c_inputs: u32, p_inputs: *const Input, cb_size: i32) -> u32;
    fn OpenInputDesktop(flags: u32, inherit: i32, desired_access: u32) -> *mut c_void;
    fn SetThreadDesktop(hdesk: *mut c_void) -> i32;
    fn CloseDesktop(hdesk: *mut c_void) -> i32;
    fn GetUserObjectInformationW(
        obj: *mut c_void,
        index: i32,
        buf: *mut c_void,
        len: u32,
        needed: *mut u32,
    ) -> i32;
}

pub(super) fn enable_per_monitor_dpi() {
    #[expect(unsafe_code, reason = "Enable per-monitor DPI awareness")]
    // Safety: `-4` selects `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_PER_MONITOR_V2);
    }
}

pub(super) fn create_stop_event() -> usize {
    let name = format!(r"Global\lanpad-stop-{}", process::id());
    let wide: Vec<u16> = OsStr::new(&name)
        .encode_wide()
        .chain(iter::once(0))
        .collect();
    #[expect(unsafe_code, reason = "Create named shutdown event for service stop")]
    // Safety: `wide` is null-terminated.
    let handle = unsafe { CreateEventW(ptr::null_mut(), 1, 0, wide.as_ptr()) };
    if handle.is_null() { 0 } else { handle.expose_provenance() }
}

pub(super) fn wait_stop_event(raw_handle: usize, millis: u32) -> bool {
    if raw_handle == 0 {
        thread::sleep(Duration::from_millis(u64::from(millis)));
        return false;
    }
    #[expect(unsafe_code, reason = "Wait on named receiver shutdown event")]
    // Safety: `raw_handle` came from `create_stop_event` and stays open until closed.
    let state =
        unsafe { WaitForSingleObject(ptr::with_exposed_provenance_mut(raw_handle), millis) };
    state == 0
}

pub(super) fn close_stop_event(raw_handle: usize) {
    if raw_handle != 0 {
        #[expect(unsafe_code, reason = "Close named shutdown event handle")]
        // Safety: `raw_handle` came from `create_stop_event`.
        unsafe {
            let _ = CloseHandle(ptr::with_exposed_provenance_mut(raw_handle));
        }
    }
}

pub(super) fn load_user32() -> *mut c_void {
    #[expect(unsafe_code, reason = "Load user32 library for pointer API")]
    // Safety: Static zero-terminated ASCII library name.
    unsafe {
        LoadLibraryA(c"user32.dll".as_ptr())
    }
}

pub(super) fn resolve_proc(module: *mut c_void, name: &CStr) -> Option<*mut c_void> {
    #[expect(unsafe_code, reason = "Resolve Win32 symbol address")]
    // Safety: `module` is a valid loaded library handle.
    let ptr = unsafe { GetProcAddress(module, name.as_ptr()) };
    (!ptr.is_null()).then_some(ptr)
}

pub(super) fn query_qpc_freq() -> u64 {
    let mut freq = 0_i64;
    #[expect(unsafe_code, reason = "Query performance counter frequency")]
    // Safety: `freq` is a valid mutable stack `i64`.
    let ok = unsafe { QueryPerformanceFrequency(&mut freq) };
    if ok == 0 || freq <= 0 {
        return 0;
    }
    u64::try_from(freq).unwrap_or(0)
}

pub(super) fn query_qpc_now() -> u64 {
    let mut now = 0_i64;
    #[expect(unsafe_code, reason = "Query performance counter timestamp")]
    // Safety: `now` is a valid mutable stack `i64`.
    let ok = unsafe { QueryPerformanceCounter(&mut now) };
    if ok == 0 || now <= 0 {
        return 0;
    }
    u64::try_from(now).unwrap_or(0)
}

pub(super) fn open_input_desktop() -> *mut c_void {
    #[expect(unsafe_code, reason = "Open active Winlogon or user desktop")]
    // Safety: Standard Win32 desktop handle lookup.
    unsafe {
        OpenInputDesktop(0, 0, DESKTOP_ALL)
    }
}

pub(super) fn set_thread_desktop(hdesk: *mut c_void) -> bool {
    #[expect(unsafe_code, reason = "Bind thread to active input desktop")]
    // Safety: `hdesk` is a valid non-null `HDESK`.
    let ok = unsafe { SetThreadDesktop(hdesk) };
    ok != 0
}

pub(super) fn close_desktop(hdesk: *mut c_void) {
    #[expect(unsafe_code, reason = "Close temporary input desktop handle")]
    // Safety: `hdesk` came from `OpenInputDesktop`.
    unsafe {
        let _ = CloseDesktop(hdesk);
    }
}

pub(super) fn read_desktop_name(hdesk: *mut c_void) -> String {
    let mut buf = [0_u16; 128];
    let mut needed = 0_u32;
    let byte_len = u32::try_from(size_of_val(&buf)).unwrap_or(256);
    #[expect(unsafe_code, reason = "Read desktop name via Win32 lookup")]
    // Safety: `buf` is writable for `byte_len` bytes.
    let ok = unsafe {
        GetUserObjectInformationW(
            hdesk,
            UOI_NAME,
            buf.as_mut_ptr().cast(),
            byte_len,
            &mut needed,
        )
    };
    if ok == 0 {
        return String::new();
    }
    let zero_pos = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..zero_pos])
}

pub(super) fn set_cursor_pos(x: i32, y: i32) {
    #[expect(unsafe_code, reason = "Warp Windows cursor to shared entry edge")]
    // Safety: Plain integer desktop coordinates.
    unsafe {
        let _ = SetCursorPos(x, y);
    }
}

pub(super) fn get_cursor_pos() -> Point {
    let mut pt = Point::default();
    #[expect(unsafe_code, reason = "Query Windows cursor position")]
    // Safety: `pt` is a valid mutable stack `Point`.
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    pt
}

pub(super) fn primary_display_rect() -> Rect {
    #[expect(unsafe_code, reason = "Read screen width via GetSystemMetrics")]
    // Safety: `0` is `SM_CXSCREEN`.
    let w = unsafe { GetSystemMetrics(0) };
    #[expect(unsafe_code, reason = "Read screen height via GetSystemMetrics")]
    // Safety: `1` is `SM_CYSCREEN`.
    let h = unsafe { GetSystemMetrics(1) };
    Rect {
        x: 0.0,
        y: 0.0,
        width: f64::from(w.max(1)),
        height: f64::from(h.max(1)),
    }
}

pub(super) fn send_key_scancode(usage: u16, direction: KeyDirection) {
    let Some(scan) = hid_to_ps2_scancode(usage) else {
        return;
    };
    let mut flags = KEYEVENTF_SCANCODE;
    if scan.extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if matches!(direction, KeyDirection::Up) {
        flags |= KEYEVENTF_KEYUP;
    }
    send_single_input(Input {
        event_class: INPUT_KEYBOARD,
        u: InputUnion {
            ki: KeybdInput {
                w_vk: 0,
                w_scan: scan.code,
                dw_flags: flags,
                time: 0,
                extra: 0,
            },
        },
    });
}

pub(super) fn send_mouse_button(button: MouseButton, state: ButtonState) {
    let (dw_flags, wheel_or_xbutton) = match (button, state) {
        (MouseButton::Left, ButtonState::Pressed) => (MOUSEEVENTF_LEFTDOWN, 0),
        (MouseButton::Left, ButtonState::Released) => (MOUSEEVENTF_LEFTUP, 0),
        (MouseButton::Right, ButtonState::Pressed) => (MOUSEEVENTF_RIGHTDOWN, 0),
        (MouseButton::Right, ButtonState::Released) => (MOUSEEVENTF_RIGHTUP, 0),
        (MouseButton::Middle, ButtonState::Pressed) => (MOUSEEVENTF_MIDDLEDOWN, 0),
        (MouseButton::Middle, ButtonState::Released) => (MOUSEEVENTF_MIDDLEUP, 0),
        (MouseButton::Back, ButtonState::Pressed) => (MOUSEEVENTF_XDOWN, XBUTTON1),
        (MouseButton::Back, ButtonState::Released) => (MOUSEEVENTF_XUP, XBUTTON1),
        (MouseButton::Forward, ButtonState::Pressed) => (MOUSEEVENTF_XDOWN, XBUTTON2),
        (MouseButton::Forward, ButtonState::Released) => (MOUSEEVENTF_XUP, XBUTTON2),
    };
    send_single_input(mouse_input(0, 0, wheel_or_xbutton, dw_flags));
}

pub(super) fn send_mouse_move(dx: i32, dy: i32) {
    send_single_input(mouse_input(dx, dy, 0, MOUSEEVENTF_MOVE));
}

pub(super) fn send_mouse_wheel(dx: i32, dy: i32) {
    if dy != 0 {
        let delta = u32::from_ne_bytes(dy.to_ne_bytes());
        send_single_input(mouse_input(0, 0, delta, MOUSEEVENTF_WHEEL));
    }
    if dx != 0 {
        let delta = u32::from_ne_bytes(dx.to_ne_bytes());
        send_single_input(mouse_input(0, 0, delta, MOUSEEVENTF_HWHEEL));
    }
}

fn mouse_input(dx: i32, dy: i32, wheel_or_xbutton: u32, dw_flags: u32) -> Input {
    Input {
        event_class: INPUT_MOUSE,
        u: InputUnion {
            mi: MouseInput {
                dx,
                dy,
                wheel_or_xbutton,
                dw_flags,
                time: 0,
                extra: 0,
            },
        },
    }
}

fn send_single_input(input: Input) {
    let cb_size = i32::try_from(size_of::<Input>()).unwrap_or(40);
    #[expect(unsafe_code, reason = "Call Win32 SendInput")]
    // Safety: `input` is a valid single-element `INPUT` struct.
    unsafe {
        let _ = SendInput(1, &input, cb_size);
    }
}
