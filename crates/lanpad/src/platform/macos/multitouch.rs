use std::ffi::c_void;
use std::slice;
use std::sync::atomic::Ordering;

use lanpad_protocol::protocol::{Buttons, Contact, Contacts, MAX_CONTACTS};
use lanpad_session::driver::CaptureInput;

use super::{GLOBAL_STATE, PlatformError};

#[repr(C)]
#[derive(Clone, Copy)]
struct MtPoint {
    x: f32,
    y: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MtVector {
    pos: MtPoint,
    vel: MtPoint,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MtTouch {
    frame: i32,
    timestamp: f64,
    identifier: i32,
    state: i32,
    finger_id: i32,
    hand_id: i32,
    normalized: MtVector,
    size: f32,
    _zero1: i32,
    angle: f32,
    major_axis: f32,
    minor_axis: f32,
    absolute_vec: MtVector,
    _zero2: [i32; 2],
    density: f32,
}

type MtContactCallback = extern "C" fn(*mut c_void, *const MtTouch, i32, f64, i32) -> i32;

#[link(name = "MultitouchSupport", kind = "framework")]
#[expect(unsafe_code, reason = "Apple MultitouchSupport framework calls")]
unsafe extern "C" {
    fn MTDeviceCreateList() -> *mut c_void;
    fn MTRegisterContactFrameCallback(device: *mut c_void, callback: MtContactCallback);
    fn MTDeviceStart(device: *mut c_void, mode: i32);
    fn CFArrayGetCount(array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(array: *const c_void, idx: isize) -> *const c_void;
}

pub(super) fn start_multitouch_devices() -> Result<(), PlatformError> {
    #[expect(unsafe_code, reason = "Enumerate Apple multitouch devices")]
    // Safety: Returns an array ref or null.
    let list = unsafe { MTDeviceCreateList() };
    if list.is_null() {
        return Err(PlatformError::Os(
            "no multitouch trackpad devices found".to_owned(),
        ));
    }
    #[expect(unsafe_code, reason = "Read multitouch device array length")]
    // Safety: `list` is a non-null array reference.
    let count = unsafe { CFArrayGetCount(list) };
    if count <= 0 {
        return Err(PlatformError::Os(
            "no multitouch trackpad devices found".to_owned(),
        ));
    }
    for i in 0..count {
        #[expect(unsafe_code, reason = "Borrow multitouch device handle from array")]
        // Safety: `i` is in `0..count`.
        let dev = unsafe { CFArrayGetValueAtIndex(list, i) }.cast_mut();
        if !dev.is_null() {
            #[expect(unsafe_code, reason = "Register multitouch contact callback")]
            // Safety: `dev` is valid and `mt_contact_callback` uses C calling convention.
            unsafe {
                MTRegisterContactFrameCallback(dev, mt_contact_callback);
            }
            #[expect(unsafe_code, reason = "Start multitouch frame delivery")]
            // Safety: `dev` is valid.
            unsafe {
                MTDeviceStart(dev, 0);
            }
        }
    }
    Ok(())
}

extern "C" fn mt_contact_callback(
    _device: *mut c_void,
    touches: *const MtTouch,
    num_touches: i32,
    _timestamp: f64,
    _frame: i32,
) -> i32 {
    let Some(state) = GLOBAL_STATE.get() else {
        return 0;
    };
    let count = usize::try_from(num_touches.max(0)).unwrap_or(0);
    let mut active_count = 0_usize;
    let mut contacts = Contacts::new();

    if !touches.is_null() && count > 0 {
        #[expect(unsafe_code, reason = "Read multitouch contact array")]
        // Safety: `touches` points to `count` valid contact entries for this callback.
        let slice = unsafe { slice::from_raw_parts(touches, count) };
        for touch in slice {
            if !matches!(touch.state, 3..=5) {
                continue;
            }
            active_count = active_count.saturating_add(1);
            if contacts.len() >= MAX_CONTACTS {
                continue;
            }
            let nx = touch.normalized.pos.x.clamp(0.0, 1.0);
            let ny = (1.0 - touch.normalized.pos.y).clamp(0.0, 1.0);
            #[expect(
                clippy::as_conversions,
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "nx and ny are clamped to [0.0, 1.0]"
            )]
            let (x, y) = (
                (nx * f32::from(u16::MAX)).round() as u16,
                (ny * f32::from(u16::MAX)).round() as u16,
            );
            let id = u8::try_from(touch.identifier.rem_euclid(32)).unwrap_or(0);
            let _ = contacts.try_push(Contact { id, x, y });
        }
    }

    state.active_fingers.store(active_count, Ordering::Relaxed);
    if state.remote_focused.load(Ordering::Relaxed) {
        let buttons = state.buttons.lock().map_or(Buttons::EMPTY, |g| *g);
        let at_us = u64::try_from(state.start_instant.elapsed().as_micros()).unwrap_or(u64::MAX);
        let _ = state.tx.try_send(CaptureInput::Contacts {
            contacts,
            buttons,
            at_us,
        });
    }
    0
}
