mod ffi;
mod multitouch;
mod objc;

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc as std_mpsc};
use std::time::{Duration, Instant};
use std::{ptr, thread};

use lanpad_protocol::keymap::{KeymapMode, mac_keycode_to_hid};
use lanpad_protocol::protocol::{
    Buttons, Contacts, EdgePosition, KeyEvent, MouseButton, PadSize, Screen,
};
use lanpad_protocol::topology::{BarrierTrigger, Edge, EdgeBarrier, EdgeBarrierConfig};
use lanpad_session::driver::{
    ButtonState, CaptureInput, ClipboardTx, CursorControl, SenderConfig, SenderHandle,
    ShutdownHandle, capture_channel, run_sender_blocking, shutdown_channel,
};
use lanpad_session::{Identity, Peer};

use self::ffi::{
    attach_and_run_tap, avoid_hesitating_cursor, create_event_tap, dispatch_on_main,
    enable_background_cursor, enter_remote_on_main, init_cocoa_window_server, leave_remote_on_main,
    primary_display_rect, re_enable_tap, read_double, read_flags, read_hid_sender_id, read_int,
    read_location, run_cf_loop, run_main_app_loop, signal_main_app_stop,
};
use self::multitouch::start_multitouch_devices;
use super::PlatformError;
use crate::clipboard::ClipboardWatcher;

const FIELD_MOUSE_BUTTON: u32 = 3;
const FIELD_KEYBOARD_KEYCODE: u32 = 9;
const FIELD_MOUSE_DELTA_X: u32 = 4;
const FIELD_MOUSE_DELTA_Y: u32 = 5;
const FIELD_SCROLL_DELTA_AXIS1: u32 = 11;
const FIELD_SCROLL_DELTA_AXIS2: u32 = 12;
const FIELD_SCROLL_IS_CONTINUOUS: u32 = 88;
const TRACKPAD_FALLBACK_WINDOW_US: u64 = 250_000;

const FLAG_SHIFT: u64 = 1 << 17;
const FLAG_CONTROL: u64 = 1 << 18;
const FLAG_ALTERNATE: u64 = 1 << 19;
const FLAG_COMMAND: u64 = 1 << 20;

const EVENT_TAP_DISABLED_BY_TIMEOUT: u32 = 0xffff_fffe;
const EVENT_TAP_DISABLED_BY_USER: u32 = 0xffff_ffff;

pub(super) struct TapState {
    pub(super) remote_focused: AtomicBool,
    pub(super) buttons: Mutex<Buttons>,
    mouse_buttons_held: Mutex<Buttons>,
    pub(super) last_contacts: Mutex<Contacts>,
    pub(super) active_fingers: AtomicUsize,
    pub(super) last_touch_us: AtomicU64,
    pub(super) trackpad_sender_ids: OnceLock<Vec<u64>>,
    pub(super) start_instant: Instant,
    barrier: Mutex<EdgeBarrier>,
    cooldown_until_us: AtomicU64,
    crossing_pending_until_us: AtomicU64,
    tap_handle: AtomicUsize,
    pub(super) tx: SenderHandle,
}

static GLOBAL_STATE: OnceLock<Arc<TapState>> = OnceLock::new();

struct MacCursorControl {
    state: Arc<TapState>,
    clipboard: ClipboardWatcher,
}

impl CursorControl for MacCursorControl {
    fn hide_and_dissociate(&mut self) {
        self.state
            .crossing_pending_until_us
            .store(0, Ordering::SeqCst);
        self.state.remote_focused.store(true, Ordering::SeqCst);
        if let Ok(mut b) = self.state.barrier.lock() {
            b.reset();
        }
        dispatch_on_main(enter_remote_on_main, ptr::null_mut());
    }

    fn show(&mut self) {
        self.state
            .crossing_pending_until_us
            .store(0, Ordering::SeqCst);
        self.state.remote_focused.store(false, Ordering::SeqCst);
        clear_trackpad_state(&self.state);
        if let Ok(mut b) = self.state.barrier.lock() {
            b.reset();
        }
        let bounds = primary_display_rect();
        let (x, y) = (
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.5,
        );
        schedule_leave_on_main(&self.state, x, y);
    }

    fn warp_and_show(&mut self, edge: Edge, edge_pos: EdgePosition) {
        self.state
            .crossing_pending_until_us
            .store(0, Ordering::SeqCst);
        self.state.remote_focused.store(false, Ordering::SeqCst);
        clear_trackpad_state(&self.state);
        if let Ok(mut b) = self.state.barrier.lock() {
            b.reset();
        }
        let (x, y) = primary_display_rect().norm_to_entry_point(edge, edge_pos, 12.0);
        schedule_leave_on_main(&self.state, x, y);
    }

    fn primary_screen(&self) -> Screen {
        let r = primary_display_rect();
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "logical display dimensions are non-negative and fit in u16"
        )]
        let (width, height) = (r.width.max(1.0) as u16, r.height.max(1.0) as u16);
        Screen { width, height }
    }

    fn pad_size(&self) -> PadSize {
        PadSize {
            width: 1300,
            height: 820,
        }
    }

    fn attach_clipboard_tx(&mut self, tx: ClipboardTx) {
        self.clipboard.attach_tx(tx);
    }

    fn detach_clipboard_tx(&mut self) {
        self.clipboard.detach_tx();
    }

    fn poll_clipboard(&mut self) -> Option<Vec<u8>> {
        self.clipboard.poll_encoded()
    }

    fn apply_clipboard(&mut self, payload: &[u8]) {
        self.clipboard.apply_encoded(payload);
    }
}

pub(super) fn run_sender(
    me: Identity,
    peer: Peer,
    shared_edge: Edge,
    keymap: KeymapMode,
    external_shutdown: ShutdownHandle,
) -> Result<(), PlatformError> {
    init_cocoa_window_server();
    avoid_hesitating_cursor();
    enable_background_cursor();

    let (cap_tx, cap_rx) = capture_channel(256);
    let state = Arc::new(TapState {
        remote_focused: AtomicBool::new(false),
        buttons: Mutex::new(Buttons::EMPTY),
        mouse_buttons_held: Mutex::new(Buttons::EMPTY),
        last_contacts: Mutex::new(Contacts::new()),
        active_fingers: AtomicUsize::new(0),
        last_touch_us: AtomicU64::new(0),
        trackpad_sender_ids: OnceLock::new(),
        start_instant: Instant::now(),
        barrier: Mutex::new(EdgeBarrier::new(EdgeBarrierConfig {
            shared_edge,
            ..EdgeBarrierConfig::default()
        })),
        cooldown_until_us: AtomicU64::new(0),
        crossing_pending_until_us: AtomicU64::new(0),
        tap_handle: AtomicUsize::new(0),
        tx: cap_tx,
    });
    let _ = GLOBAL_STATE.set(Arc::clone(&state));
    let sender_ids = start_multitouch_devices()?;
    let _ = state.trackpad_sender_ids.set(sender_ids);

    let (ready_tx, ready_rx) = std_mpsc::sync_channel::<Result<(), PlatformError>>(1);
    let tap_state = Arc::clone(&state);
    thread::Builder::new()
        .name("lanpad-macos-tap".to_owned())
        .spawn(move || run_event_tap_loop(tap_state, &ready_tx))
        .map_err(|err| PlatformError::Os(format!("failed to spawn tap thread: {err}")))?;

    ready_rx.recv().map_err(|_| {
        PlatformError::Os("event tap thread exited before signaling ready".to_owned())
    })??;

    let (driver_shut_tx, driver_shut_rx) = shutdown_channel();
    thread::Builder::new()
        .name("lanpad-shut-watch".to_owned())
        .spawn(move || {
            while !external_shutdown.is_triggered() {
                thread::sleep(Duration::from_millis(100));
            }
            driver_shut_tx.trigger();
            signal_main_app_stop();
        })
        .map_err(|err| PlatformError::Os(format!("failed to spawn shutdown watcher: {err}")))?;

    let mut cursor = MacCursorControl {
        state,
        clipboard: ClipboardWatcher::new(),
    };
    let config = SenderConfig::new(peer, shared_edge, keymap);
    let sender_join = thread::Builder::new()
        .name("lanpad-sender".to_owned())
        .spawn(move || run_sender_blocking(me, config, cap_rx, &mut cursor, driver_shut_rx))
        .map_err(|err| PlatformError::Os(format!("failed to spawn sender thread: {err}")))?;

    run_main_app_loop();
    let res = sender_join
        .join()
        .map_err(|_| PlatformError::Os("sender thread panicked".to_owned()))?;
    res.map_err(PlatformError::from)
}

fn schedule_leave_on_main(state: &Arc<TapState>, x: f64, y: f64) {
    let now_us = u64::try_from(state.start_instant.elapsed().as_micros()).unwrap_or(u64::MAX);
    state
        .cooldown_until_us
        .store(now_us.saturating_add(100_000), Ordering::Relaxed);
    let ctx = Box::into_raw(Box::new((x, y))).cast::<c_void>();
    dispatch_on_main(leave_remote_on_main, ctx);
}

fn run_event_tap_loop(
    state: Arc<TapState>,
    ready_tx: &std_mpsc::SyncSender<Result<(), PlatformError>>,
) {
    let mask: u64 = (1 << 1)
        | (1 << 2)
        | (1 << 3)
        | (1 << 4)
        | (1 << 5)
        | (1 << 6)
        | (1 << 7)
        | (1 << 10)
        | (1 << 11)
        | (1 << 12)
        | (1 << 22)
        | (1 << 25)
        | (1 << 26)
        | (1 << 27)
        | (1 << 29)
        | (1 << 30)
        | (1 << 31);
    let tap_ref = Arc::clone(&state);
    let state_ptr = Arc::into_raw(state).cast_mut().cast::<c_void>();
    let tap = create_event_tap(mask, event_tap_callback, state_ptr);
    if tap.is_null() {
        #[expect(unsafe_code, reason = "Reclaim TapState after failed tap setup")]
        // Safety: `state_ptr` came from `Arc::into_raw`.
        unsafe {
            drop(Arc::from_raw(state_ptr.cast::<TapState>()));
        }
        let _ = ready_tx.send(Err(PlatformError::Os(
            "failed to create CGEventTap; grant Accessibility & Input Monitoring permissions"
                .to_owned(),
        )));
        return;
    }
    tap_ref
        .tap_handle
        .store(tap.expose_provenance(), Ordering::SeqCst);
    if !attach_and_run_tap(tap) {
        let _ = ready_tx.send(Err(PlatformError::Os(
            "failed to create CFRunLoopSource for event tap".to_owned(),
        )));
        return;
    }
    let _ = ready_tx.send(Ok(()));
    run_cf_loop();
}

extern "C" fn event_tap_callback(
    _proxy: *mut c_void,
    raw_kind: u32,
    raw_event: *mut c_void,
    tap_ctx: *mut c_void,
) -> *mut c_void {
    if tap_ctx.is_null() || raw_event.is_null() {
        return raw_event;
    }
    #[expect(unsafe_code, reason = "Borrow leaked TapState inside event tap")]
    // Safety: `tap_ctx` stays alive for the lifetime of the tap thread.
    let state = unsafe { &*tap_ctx.cast::<TapState>() };
    if raw_kind == EVENT_TAP_DISABLED_BY_TIMEOUT || raw_kind == EVENT_TAP_DISABLED_BY_USER {
        let raw_tap = state.tap_handle.load(Ordering::Acquire);
        if raw_tap != 0 {
            re_enable_tap(ptr::with_exposed_provenance_mut(raw_tap));
        }
        return raw_event;
    }

    let focused = state.remote_focused.load(Ordering::Relaxed);
    let at_us = u64::try_from(state.start_instant.elapsed().as_micros()).unwrap_or(u64::MAX);

    if raw_kind == 10 {
        let keycode = read_int(raw_event, FIELD_KEYBOARD_KEYCODE);
        let flags = read_flags(raw_event);
        let panic_mask = FLAG_CONTROL | FLAG_ALTERNATE | FLAG_COMMAND;
        if focused && keycode == 53 && (flags & panic_mask) == panic_mask {
            let _ = state.tx.try_send(CaptureInput::ReleaseGesture);
            return ptr::null_mut();
        }
    }

    if !focused {
        if at_us < state.cooldown_until_us.load(Ordering::Relaxed)
            || at_us < state.crossing_pending_until_us.load(Ordering::Relaxed)
        {
            return raw_event;
        }
        if matches!(raw_kind, 5 | 6 | 7 | 27) {
            let loc = read_location(raw_event);
            let dx = read_double(raw_event, FIELD_MOUSE_DELTA_X);
            let dy = read_double(raw_event, FIELD_MOUSE_DELTA_Y);
            let fingers = state.active_fingers.load(Ordering::Relaxed);
            let active_fingers = (fingers > 0).then_some(fingers);
            if let Ok(mut barrier) = state.barrier.try_lock()
                && let BarrierTrigger::Cross { edge: _, edge_pos } =
                    barrier.update(primary_display_rect(), loc.x, loc.y, dx, dy, active_fingers)
            {
                barrier.reset();
                if state.tx.try_send(CaptureInput::EdgeCrossed { edge_pos }) {
                    state
                        .crossing_pending_until_us
                        .store(at_us.saturating_add(150_000), Ordering::Release);
                    return ptr::null_mut();
                }
            }
        }
        return raw_event;
    }

    forward_focused_event(state, raw_kind, raw_event, at_us);
    ptr::null_mut()
}

fn clear_trackpad_state(state: &TapState) {
    if let Ok(mut guard) = state.buttons.lock() {
        *guard = Buttons::EMPTY;
    }
    if let Ok(mut guard) = state.mouse_buttons_held.lock() {
        *guard = Buttons::EMPTY;
    }
    if let Ok(mut guard) = state.last_contacts.lock() {
        *guard = Contacts::new();
    }
}

fn is_trackpad_event(state: &TapState, raw_event: *const c_void, at_us: u64) -> bool {
    if let Some(sender_id) = read_hid_sender_id(raw_event) {
        if let Some(ids) = state.trackpad_sender_ids.get()
            && ids.contains(&sender_id)
        {
            return true;
        }
        return state.active_fingers.load(Ordering::Relaxed) > 0;
    }
    if state.active_fingers.load(Ordering::Relaxed) > 0 {
        return true;
    }
    let last_touch = state.last_touch_us.load(Ordering::Relaxed);
    last_touch != 0 && at_us.saturating_sub(last_touch) < TRACKPAD_FALLBACK_WINDOW_US
}

fn forward_focused_event(state: &TapState, raw_kind: u32, raw_event: *const c_void, at_us: u64) {
    let trackpad_active = state.active_fingers.load(Ordering::Relaxed) > 0;
    match raw_kind {
        5 | 6 | 7 | 27 => {
            if trackpad_active || is_trackpad_event(state, raw_event, at_us) {
                return;
            }
            let dx = clamp_i16(read_double(raw_event, FIELD_MOUSE_DELTA_X));
            let dy = clamp_i16(read_double(raw_event, FIELD_MOUSE_DELTA_Y));
            if dx != 0 || dy != 0 {
                let _ = state
                    .tx
                    .try_send(CaptureInput::PointerMove { dx, dy, at_us });
            }
        }
        1..=4 => {
            let (button, btn_state) = match raw_kind {
                1 => (MouseButton::Left, ButtonState::Pressed),
                2 => (MouseButton::Left, ButtonState::Released),
                3 => (MouseButton::Right, ButtonState::Pressed),
                _ => (MouseButton::Right, ButtonState::Released),
            };
            route_primary_button(state, raw_event, button, btn_state, at_us);
        }
        25 | 26 => {
            if let Some(button) = other_mouse_button(read_int(raw_event, FIELD_MOUSE_BUTTON)) {
                let btn_state =
                    if raw_kind == 25 { ButtonState::Pressed } else { ButtonState::Released };
                send_mouse_button(state, button, btn_state, at_us);
            }
        }
        22 => {
            let is_continuous = read_int(raw_event, FIELD_SCROLL_IS_CONTINUOUS) != 0;
            if trackpad_active || is_continuous || is_trackpad_event(state, raw_event, at_us) {
                return;
            }
            let dy = i16::try_from(read_int(raw_event, FIELD_SCROLL_DELTA_AXIS1))
                .unwrap_or(0)
                .saturating_mul(120);
            let dx = i16::try_from(read_int(raw_event, FIELD_SCROLL_DELTA_AXIS2))
                .unwrap_or(0)
                .saturating_mul(120);
            if dx != 0 || dy != 0 {
                let _ = state.tx.try_send(CaptureInput::Wheel { dx, dy, at_us });
            }
        }
        10 | 11 => {
            if let Some(usage) = mac_keycode_to_hid(read_int(raw_event, FIELD_KEYBOARD_KEYCODE)) {
                let ev = if raw_kind == 10 {
                    KeyEvent::Down { usage, at_us }
                } else {
                    KeyEvent::Up { usage, at_us }
                };
                let _ = state.tx.try_send(CaptureInput::Key(ev));
            }
        }
        12 => {
            let keycode = read_int(raw_event, FIELD_KEYBOARD_KEYCODE);
            let flags = read_flags(raw_event);
            if let Some((usage, is_down)) = mac_modifier_to_hid(keycode, flags) {
                let ev = if is_down {
                    KeyEvent::Down { usage, at_us }
                } else {
                    KeyEvent::Up { usage, at_us }
                };
                let _ = state.tx.try_send(CaptureInput::Key(ev));
            }
        }
        _ => {}
    }
}

fn route_primary_button(
    state: &TapState,
    raw_event: *const c_void,
    button: MouseButton,
    btn_state: ButtonState,
    at_us: u64,
) {
    match btn_state {
        ButtonState::Pressed => {
            if is_trackpad_event(state, raw_event, at_us) {
                update_trackpad_button(state, button, btn_state, at_us);
            } else {
                if let Ok(mut guard) = state.mouse_buttons_held.lock() {
                    guard.insert(button.mask());
                }
                send_mouse_button(state, button, btn_state, at_us);
            }
        }
        ButtonState::Released => {
            let was_mouse = state.mouse_buttons_held.lock().is_ok_and(|mut guard| {
                let held = guard.contains(button.mask());
                guard.remove(button.mask());
                held
            });
            if was_mouse {
                send_mouse_button(state, button, btn_state, at_us);
            } else {
                update_trackpad_button(state, button, btn_state, at_us);
            }
        }
    }
}

fn update_trackpad_button(
    state: &TapState,
    button: MouseButton,
    btn_state: ButtonState,
    at_us: u64,
) {
    let contacts = state
        .last_contacts
        .lock()
        .map_or_else(|_| Contacts::new(), |g| *g);
    let changed_buttons = state.buttons.lock().ok().and_then(|mut guard| {
        let prev = *guard;
        match btn_state {
            ButtonState::Pressed => {
                if !contacts.is_empty() && state.active_fingers.load(Ordering::Relaxed) > 0 {
                    guard.insert(button.mask());
                }
            }
            ButtonState::Released => {
                guard.remove(button.mask());
            }
        }
        (*guard != prev).then_some(*guard)
    });
    if let Some(buttons) = changed_buttons {
        let _ = state.tx.try_send(CaptureInput::Contacts {
            contacts,
            buttons,
            at_us,
        });
    }
}

fn send_mouse_button(state: &TapState, button: MouseButton, btn_state: ButtonState, at_us: u64) {
    let _ = state.tx.try_send(CaptureInput::Button {
        button,
        state: btn_state,
        at_us,
    });
}

const fn other_mouse_button(num: i64) -> Option<MouseButton> {
    match num {
        2 => Some(MouseButton::Middle),
        3 => Some(MouseButton::Back),
        4 => Some(MouseButton::Forward),
        _ => None,
    }
}

const fn mac_modifier_to_hid(vk: i64, flags: u64) -> Option<(u16, bool)> {
    match vk {
        55 => Some((0xe3, (flags & FLAG_COMMAND) != 0)),
        54 => Some((0xe7, (flags & FLAG_COMMAND) != 0)),
        56 => Some((0xe1, (flags & FLAG_SHIFT) != 0)),
        60 => Some((0xe5, (flags & FLAG_SHIFT) != 0)),
        58 => Some((0xe2, (flags & FLAG_ALTERNATE) != 0)),
        61 => Some((0xe6, (flags & FLAG_ALTERNATE) != 0)),
        59 => Some((0xe0, (flags & FLAG_CONTROL) != 0)),
        62 => Some((0xe4, (flags & FLAG_CONTROL) != 0)),
        _ => None,
    }
}

fn clamp_i16(val: f64) -> i16 {
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "clamped to i16 range before conversion"
    )]
    let out = val.round().clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
    out
}
