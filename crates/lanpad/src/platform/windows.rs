mod ffi;
mod touchpad;

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use std::{env, mem, thread};

use lanpad_protocol::focus::ReceiverEffects;
use lanpad_protocol::protocol::{EdgePosition, MouseButton, PadSize, Screen};
use lanpad_protocol::topology::{BarrierTrigger, Edge, EdgeBarrier, EdgeBarrierConfig};
use lanpad_session::driver::{
    ButtonState, ClipboardTx, InputInjector, ReceiverConfig, ShutdownHandle, run_receiver_blocking,
    shutdown_channel,
};
use lanpad_session::{Identity, PublicKey};

use self::ffi::{
    KeyDirection, Point, close_desktop, close_stop_event, create_stop_event,
    enable_per_monitor_dpi, get_cursor_pos, open_input_desktop, primary_display_rect,
    read_desktop_name, send_key_scancode, send_mouse_button, send_mouse_move, send_mouse_wheel,
    set_cursor_pos, set_thread_desktop, wait_stop_event,
};
use self::touchpad::SyntheticTouchpad;
use super::{
    DEFAULT_TOUCHPAD_HEIGHT_HIMETRIC, DEFAULT_TOUCHPAD_WIDTH_HIMETRIC, PlatformError,
    TOUCHPAD_SCALE_ENV, parse_touchpad_scale, scale_touchpad_himetric,
};
use crate::clipboard::ClipboardWatcher;

const DESKTOP_POLL_INTERVAL: Duration = Duration::from_millis(250);

pub(super) struct WindowsInjector {
    active_desktop: String,
    touchpad: Option<SyntheticTouchpad>,
    touchpad_attempted: bool,
    pad_himetric: (u32, u32),
    touchpad_scale: Option<f64>,
    last_desktop_check: Option<Instant>,
    held_keys: BTreeSet<u16>,
    held_buttons: BTreeSet<u8>,
    last_cursor: Option<Point>,
    pending_dx: f64,
    pending_dy: f64,
    last_single_contact: Option<(u16, u16)>,
    last_finger_count: Option<usize>,
    barrier: EdgeBarrier,
    clipboard: ClipboardWatcher,
}

impl WindowsInjector {
    pub(super) fn new(return_edge: Edge) -> Self {
        enable_per_monitor_dpi();
        let touchpad_scale = env::var(TOUCHPAD_SCALE_ENV)
            .ok()
            .and_then(|raw| parse_touchpad_scale(&raw));
        let mut this = Self {
            active_desktop: String::new(),
            touchpad: None,
            touchpad_attempted: false,
            pad_himetric: (
                DEFAULT_TOUCHPAD_WIDTH_HIMETRIC,
                DEFAULT_TOUCHPAD_HEIGHT_HIMETRIC,
            ),
            touchpad_scale,
            last_desktop_check: None,
            held_keys: BTreeSet::new(),
            held_buttons: BTreeSet::new(),
            last_cursor: None,
            pending_dx: 0.0,
            pending_dy: 0.0,
            last_single_contact: None,
            last_finger_count: None,
            barrier: EdgeBarrier::new(EdgeBarrierConfig {
                shared_edge: return_edge,
                ..EdgeBarrierConfig::default()
            }),
            clipboard: ClipboardWatcher::new(),
        };
        this.ensure_active_desktop();
        this
    }
}

impl InputInjector for WindowsInjector {
    fn configure_peer(&mut self, sender_screen: Screen, sender_pad: PadSize) {
        let bounds = primary_display_rect();
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "display bounds are non-negative screen pixels clamped to u16"
        )]
        let receiver_screen = Screen {
            width: bounds.width.clamp(0.0, f64::from(u16::MAX)) as u16,
            height: bounds.height.clamp(0.0, f64::from(u16::MAX)) as u16,
        };
        let next = scale_touchpad_himetric(
            sender_pad,
            sender_screen,
            receiver_screen,
            self.touchpad_scale,
        );
        if next != self.pad_himetric {
            self.pad_himetric = next;
            self.touchpad_attempted = false;
            self.last_desktop_check = None;
            self.ensure_active_desktop();
        }
    }

    fn ensure_active_desktop(&mut self) {
        if let Some(last) = self.last_desktop_check
            && last.elapsed() < DESKTOP_POLL_INTERVAL
            && !self.active_desktop.is_empty()
        {
            return;
        }
        self.last_desktop_check = Some(Instant::now());

        let hdesk = open_input_desktop();
        if hdesk.is_null() {
            return;
        }
        let name = read_desktop_name(hdesk);
        if name != self.active_desktop {
            self.touchpad_attempted = false;
        }
        if name != self.active_desktop || !self.touchpad_attempted {
            let switched = set_thread_desktop(hdesk);
            if switched || !self.touchpad_attempted {
                self.touchpad = None;
                self.touchpad = SyntheticTouchpad::new(self.pad_himetric.0, self.pad_himetric.1);
                self.touchpad_attempted = true;
                self.active_desktop = name;
            }
        }
        close_desktop(hdesk);
    }

    fn apply(&mut self, effects: &ReceiverEffects) {
        if effects.release_all {
            self.release_all();
        }
        if let Some(usage) = effects.key_down {
            self.held_keys.insert(usage);
            send_key_scancode(usage, KeyDirection::Down);
        }
        if let Some(usage) = effects.key_up {
            self.held_keys.remove(&usage);
            send_key_scancode(usage, KeyDirection::Up);
        }
        for &usage in &effects.resync_keys {
            self.held_keys.insert(usage);
            send_key_scancode(usage, KeyDirection::Down);
        }
        if let Some((button, pressed)) = effects.button {
            let tag = button_tag(button);
            let btn_state = if pressed {
                self.held_buttons.insert(tag);
                ButtonState::Pressed
            } else {
                self.held_buttons.remove(&tag);
                ButtonState::Released
            };
            send_mouse_button(button, btn_state);
        }
        if let Some((dx, dy)) = effects.pointer_move {
            self.pending_dx += f64::from(dx);
            self.pending_dy += f64::from(dy);
            send_mouse_move(i32::from(dx), i32::from(dy));
        }
        if let Some((dx, dy)) = effects.wheel {
            send_mouse_wheel(i32::from(dx), i32::from(dy));
        }
        if let Some(contacts) = &effects.contacts {
            self.last_finger_count = (!contacts.is_empty()).then_some(contacts.len());
            if let [single] = contacts.as_slice() {
                if let Some((prev_x, prev_y)) = self.last_single_contact {
                    let bounds = primary_display_rect();
                    let norm_max = f64::from(u16::MAX);
                    self.pending_dx +=
                        ((f64::from(single.x) - f64::from(prev_x)) / norm_max) * bounds.width;
                    self.pending_dy +=
                        ((f64::from(single.y) - f64::from(prev_y)) / norm_max) * bounds.height;
                }
                self.last_single_contact = Some((single.x, single.y));
            } else {
                self.last_single_contact = None;
            }
            if let Some(tp) = self.touchpad.as_mut() {
                tp.apply_snapshot(contacts, effects.contact_buttons.unwrap_or_default());
            }
        }
    }

    fn release_all(&mut self) {
        for usage in mem::take(&mut self.held_keys) {
            send_key_scancode(usage, KeyDirection::Up);
        }
        for tag in mem::take(&mut self.held_buttons) {
            if let Some(btn) = tag_to_button(tag) {
                send_mouse_button(btn, ButtonState::Released);
            }
        }
        if let Some(tp) = self.touchpad.as_mut() {
            tp.release_all();
        }
        self.barrier.reset();
        self.last_cursor = None;
        self.pending_dx = 0.0;
        self.pending_dy = 0.0;
        self.last_single_contact = None;
        self.last_finger_count = None;
    }

    fn warp_to_entry(&mut self, return_edge: Edge, edge_pos: EdgePosition) {
        self.last_desktop_check = None;
        let bounds = primary_display_rect();
        let (fx, fy) = bounds.norm_to_entry_point(return_edge, edge_pos, 16.0);
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            reason = "screen pixels fit cleanly in i32"
        )]
        let (x, y) = (fx.round() as i32, fy.round() as i32);
        set_cursor_pos(x, y);
        self.last_cursor = Some(Point { x, y });
        self.pending_dx = 0.0;
        self.pending_dy = 0.0;
        self.last_single_contact = None;
        self.last_finger_count = None;
        self.barrier.reset();
    }

    fn poll_return_edge(&mut self, return_edge: Edge) -> Option<EdgePosition> {
        let pt = get_cursor_pos();
        let cursor_dx_dy = self.last_cursor.map_or((0.0, 0.0), |prev| {
            (
                f64::from(pt.x.saturating_sub(prev.x)),
                f64::from(pt.y.saturating_sub(prev.y)),
            )
        });
        let injected_dx = mem::take(&mut self.pending_dx);
        let injected_dy = mem::take(&mut self.pending_dy);
        let (dx, dy) = if injected_dx != 0.0 || injected_dy != 0.0 {
            (injected_dx, injected_dy)
        } else {
            cursor_dx_dy
        };
        self.last_cursor = Some(pt);
        if self.barrier.config().shared_edge != return_edge {
            self.barrier = EdgeBarrier::new(EdgeBarrierConfig {
                shared_edge: return_edge,
                ..EdgeBarrierConfig::default()
            });
        }
        match self.barrier.update(
            primary_display_rect(),
            f64::from(pt.x),
            f64::from(pt.y),
            dx,
            dy,
            self.last_finger_count,
        ) {
            BarrierTrigger::Cross { edge: _, edge_pos } => Some(edge_pos),
            BarrierTrigger::Stay => None,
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

pub(super) fn run_receiver(
    me: Identity,
    trusted: Vec<PublicKey>,
    bind_addr: SocketAddr,
    return_edge: Edge,
    shutdown: ShutdownHandle,
) -> Result<(), PlatformError> {
    let mut injector = WindowsInjector::new(return_edge);
    let (shut_tx, shut_rx) = shutdown_channel();
    let cfg = ReceiverConfig::new(bind_addr, return_edge);
    let stop_event = create_stop_event();
    thread::spawn(move || {
        while !shutdown.is_triggered() && !wait_stop_event(stop_event, 100) {}
        close_stop_event(stop_event);
        shut_tx.trigger();
    });
    run_receiver_blocking(me, trusted, cfg, &mut injector, shut_rx).map_err(PlatformError::from)
}

const fn button_tag(button: MouseButton) -> u8 {
    match button {
        MouseButton::Left => 0,
        MouseButton::Right => 1,
        MouseButton::Middle => 2,
        MouseButton::Back => 3,
        MouseButton::Forward => 4,
    }
}

const fn tag_to_button(tag: u8) -> Option<MouseButton> {
    match tag {
        0 => Some(MouseButton::Left),
        1 => Some(MouseButton::Right),
        2 => Some(MouseButton::Middle),
        3 => Some(MouseButton::Back),
        4 => Some(MouseButton::Forward),
        _ => None,
    }
}
