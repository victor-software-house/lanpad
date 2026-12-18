use std::collections::BTreeMap;
use std::ffi::c_void;
use std::{mem, ptr};

use lanpad_protocol::protocol::{Buttons, Contact, Contacts, MAX_CONTACTS};

use super::ffi::{
    CreateSynthFn, DestroySynthFn, InjectSynthFn, POINTER_CHANGE_FIRSTBUTTON_DOWN,
    POINTER_CHANGE_FIRSTBUTTON_UP, POINTER_CHANGE_NONE, POINTER_FEEDBACK_NONE,
    POINTER_FLAG_CONFIDENCE, POINTER_FLAG_DOWN, POINTER_FLAG_FIRSTBUTTON, POINTER_FLAG_INCONTACT,
    POINTER_FLAG_INRANGE, POINTER_FLAG_PRIMARY, POINTER_FLAG_UP, POINTER_FLAG_UPDATE, PT_TOUCHPAD,
    Point, PointerInputUnion, PointerRecord, PointerTouchRecord, SDCO_PHYSICAL_SIZE,
    SyntheticDeviceParams, load_user32, query_qpc_freq, query_qpc_now, resolve_proc,
};
use crate::platform::{ClickpadButtonTransition, ClickpadState};

pub(super) struct SyntheticTouchpad {
    handle: *mut c_void,
    inject_fn: InjectSynthFn,
    destroy_fn: DestroySynthFn,
    width_himetric: u32,
    height_himetric: u32,
    qpc_freq: u64,
    last_qpc: u64,
    active_contacts: BTreeMap<u8, (i32, i32)>,
    clickpad: ClickpadState,
}

#[expect(
    unsafe_code,
    reason = "Synthetic device handle is owned by injector task"
)]
unsafe impl Send for SyntheticTouchpad {}

impl Drop for SyntheticTouchpad {
    fn drop(&mut self) {
        self.release_all();
        if !self.handle.is_null() {
            #[expect(unsafe_code, reason = "Destroy synthetic touchpad device")]
            // Safety: `self.handle` came from the create call.
            unsafe {
                (self.destroy_fn)(self.handle);
            }
            self.handle = ptr::null_mut();
        }
    }
}

impl SyntheticTouchpad {
    pub(super) fn new(width_himetric: u32, height_himetric: u32) -> Option<Self> {
        let user32 = load_user32();
        if user32.is_null() {
            return None;
        }
        let p_create = resolve_proc(user32, c"CreateSyntheticPointerDevice2")?;
        let p_inject = resolve_proc(user32, c"InjectSyntheticPointerInput")?;
        let p_destroy = resolve_proc(user32, c"DestroySyntheticPointerDevice")?;

        #[expect(unsafe_code, reason = "Cast CreateSyntheticPointerDevice2 proc")]
        // Safety: Matches Windows touchpad header shape.
        let create_fn: CreateSynthFn = unsafe { mem::transmute(p_create) };
        #[expect(unsafe_code, reason = "Cast InjectSyntheticPointerInput proc")]
        // Safety: Matches Windows touchpad header shape.
        let inject_fn: InjectSynthFn = unsafe { mem::transmute(p_inject) };
        #[expect(unsafe_code, reason = "Cast DestroySyntheticPointerDevice proc")]
        // Safety: Matches Windows touchpad header shape.
        let destroy_fn: DestroySynthFn = unsafe { mem::transmute(p_destroy) };

        let params = SyntheticDeviceParams {
            pointer_mode: PT_TOUCHPAD,
            max_count: u32::try_from(MAX_CONTACTS).unwrap_or(5),
            feedback_mode: POINTER_FEEDBACK_NONE,
            h_monitor: ptr::null_mut(),
            device_width: width_himetric.max(1000),
            device_height: height_himetric.max(1000),
            options: SDCO_PHYSICAL_SIZE,
        };
        #[expect(unsafe_code, reason = "Create Win11 synthetic touchpad device")]
        // Safety: All fields of `params` are set.
        let handle = unsafe { create_fn(&params) };
        if handle.is_null() {
            return None;
        }
        Some(Self {
            handle,
            inject_fn,
            destroy_fn,
            width_himetric: params.device_width,
            height_himetric: params.device_height,
            qpc_freq: query_qpc_freq(),
            last_qpc: 0,
            active_contacts: BTreeMap::new(),
            clickpad: ClickpadState::new(),
        })
    }

    pub(super) fn apply_snapshot(&mut self, contacts: &Contacts, buttons: Buttons) {
        let qpc = self.next_qpc();
        let mut contact_ids = [0_u8; MAX_CONTACTS];
        let id_count = contacts.len().min(MAX_CONTACTS);
        for (dst, contact) in contact_ids[..id_count].iter_mut().zip(contacts.as_slice()) {
            *dst = contact.id;
        }
        let (button_down, transition_kind, primary_id) =
            self.clickpad.update(&contact_ids[..id_count], buttons);
        let button_flag = if button_down { POINTER_FLAG_FIRSTBUTTON } else { 0 };
        let button_change = transition_to_win32(transition_kind);
        let active_change = if contacts.is_empty() { POINTER_CHANGE_NONE } else { button_change };
        let stale_change = if contacts.is_empty() { button_change } else { POINTER_CHANGE_NONE };

        let mut records = Vec::with_capacity(contacts.len() + self.active_contacts.len());
        let mut seen = 0_u32;

        for c in contacts.as_slice() {
            let bit = 1_u32.checked_shl(u32::from(c.id)).unwrap_or(0);
            seen |= bit;
            let (hx, hy) = self.to_himetric(c);
            let transition = if self.active_contacts.insert(c.id, (hx, hy)).is_some() {
                POINTER_FLAG_UPDATE
            } else {
                POINTER_FLAG_DOWN
            };
            let primary_flag = if primary_id == Some(c.id) { POINTER_FLAG_PRIMARY } else { 0 };
            let flags = POINTER_FLAG_INRANGE
                | POINTER_FLAG_INCONTACT
                | POINTER_FLAG_CONFIDENCE
                | primary_flag
                | button_flag
                | transition;
            records.push(make_touch_record(c.id, hx, hy, flags, active_change, qpc));
        }

        let stale: Vec<(u8, i32, i32)> = self
            .active_contacts
            .iter()
            .filter_map(|(&id, &(hx, hy))| {
                let bit = 1_u32.checked_shl(u32::from(id)).unwrap_or(0);
                ((seen & bit) == 0).then_some((id, hx, hy))
            })
            .collect();
        for (id, hx, hy) in stale {
            self.active_contacts.remove(&id);
            let primary_flag = if contacts.is_empty() && primary_id == Some(id) {
                POINTER_FLAG_PRIMARY
            } else {
                0
            };
            records.push(make_touch_record(
                id,
                hx,
                hy,
                POINTER_FLAG_UP | POINTER_FLAG_CONFIDENCE | primary_flag,
                stale_change,
                qpc,
            ));
        }

        self.submit(&records);
    }

    pub(super) fn release_all(&mut self) {
        let (transition_kind, primary_id) = self.clickpad.release_all();
        if self.active_contacts.is_empty() {
            return;
        }
        let qpc = self.next_qpc();
        let button_change = transition_to_win32(transition_kind);
        let records: Vec<PointerInputUnion> = self
            .active_contacts
            .iter()
            .map(|(&id, &(hx, hy))| {
                let primary_flag = if primary_id == Some(id) { POINTER_FLAG_PRIMARY } else { 0 };
                make_touch_record(
                    id,
                    hx,
                    hy,
                    POINTER_FLAG_UP | POINTER_FLAG_CONFIDENCE | primary_flag,
                    button_change,
                    qpc,
                )
            })
            .collect();
        self.active_contacts.clear();
        self.submit(&records);
    }

    fn to_himetric(&self, c: &Contact) -> (i32, i32) {
        let x = (u64::from(c.x) * u64::from(self.width_himetric)) / u64::from(u16::MAX);
        let y = (u64::from(c.y) * u64::from(self.height_himetric)) / u64::from(u16::MAX);
        (i32::try_from(x).unwrap_or(0), i32::try_from(y).unwrap_or(0))
    }

    fn next_qpc(&mut self) -> u64 {
        if self.qpc_freq == 0 {
            return 0;
        }
        let now = query_qpc_now();
        let next = if now <= self.last_qpc { self.last_qpc.saturating_add(1) } else { now };
        self.last_qpc = next;
        next
    }

    fn submit(&self, records: &[PointerInputUnion]) {
        if records.is_empty() {
            return;
        }
        let count = u32::try_from(records.len()).unwrap_or(0);
        #[expect(unsafe_code, reason = "Call InjectSyntheticPointerInput")]
        // Safety: `self.handle` is live and `records` contains `count` elements.
        unsafe {
            let _ = (self.inject_fn)(self.handle, records.as_ptr(), count);
        }
    }
}

const fn transition_to_win32(transition: ClickpadButtonTransition) -> u32 {
    match transition {
        ClickpadButtonTransition::None => POINTER_CHANGE_NONE,
        ClickpadButtonTransition::FirstButtonDown => POINTER_CHANGE_FIRSTBUTTON_DOWN,
        ClickpadButtonTransition::FirstButtonUp => POINTER_CHANGE_FIRSTBUTTON_UP,
    }
}

fn make_touch_record(
    id: u8,
    hx: i32,
    hy: i32,
    flags: u32,
    button_change: u32,
    qpc: u64,
) -> PointerInputUnion {
    let mut ptr_rec = PointerRecord::default();
    ptr_rec.pointer_id = u32::from(id);
    ptr_rec.pointer_flags = flags;
    ptr_rec.pt_himetric_location = Point { x: hx, y: hy };
    ptr_rec.performance_count = qpc;
    ptr_rec.button_change = button_change;
    PointerInputUnion {
        pointer_mode: PT_TOUCHPAD,
        _pad: 0,
        touch: PointerTouchRecord {
            pointer: ptr_rec,
            ..PointerTouchRecord::default()
        },
    }
}
