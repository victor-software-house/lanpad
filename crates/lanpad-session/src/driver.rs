//! Async and blocking session loops for Mac sender and Windows receiver hosts.

mod receiver;
mod sender;

use std::net::SocketAddr;
use std::time::Duration;

use lanpad_protocol::focus::{DEFAULT_MAX_KEY_AGE_US, ReceiverEffects};
use lanpad_protocol::keymap::KeymapMode;
use lanpad_protocol::protocol::{
    Buttons, Contacts, EdgePosition, KeyEvent, MouseButton, PadSize, Screen,
};
use lanpad_protocol::topology::Edge;
pub use receiver::{run_receiver_blocking, run_receiver_loop, run_receiver_session};
pub use sender::{run_sender_blocking, run_sender_loop, run_sender_session};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

use crate::config::{Peer, SessionConfig};
use crate::session::ContactChannel;

pub(super) const CLIPBOARD_POLL_INTERVAL: Duration = Duration::from_millis(250);
pub(super) const BULK_INBOX_CAPACITY: usize = 8;
pub(super) const CLIPBOARD_OUTBOUND_CAPACITY: usize = 32;

/// Bounded handle for queuing asynchronous outbound clipboard messages.
#[derive(Debug, Clone)]
pub struct ClipboardTx {
    tx: mpsc::Sender<Vec<u8>>,
}

impl ClipboardTx {
    pub(super) const fn new(tx: mpsc::Sender<Vec<u8>>) -> Self {
        Self { tx }
    }

    /// Enqueues an encoded clipboard frame without blocking, returning `false`
    /// when the channel is full or closed.
    #[must_use]
    pub fn try_send(&self, bytes: Vec<u8>) -> bool {
        self.tx.try_send(bytes).is_ok()
    }
}

pub(super) fn spawn_bulk_send(
    contacts: &ContactChannel,
    bytes: Vec<u8>,
    bulk_sends: &mut JoinSet<()>,
) {
    while bulk_sends.try_join_next().is_some() {}
    let ch = contacts.clone();
    bulk_sends.spawn(async move {
        if let Ok(sender) = ch.open_bulk_sender().await {
            let _ = sender.send_all(&bytes).await;
        }
    });
}

pub(super) fn spawn_clipboard_send(
    contacts: &ContactChannel,
    poll: impl FnOnce() -> Option<Vec<u8>>,
    bulk_sends: &mut JoinSet<()>,
) {
    while bulk_sends.try_join_next().is_some() {}
    let Some(bytes) = poll() else {
        return;
    };
    spawn_bulk_send(contacts, bytes, bulk_sends);
}

/// Interval between settle-repeat contact datagrams after fingers settle.
pub const DEFAULT_SETTLE_REPEAT_INTERVAL: Duration = Duration::from_millis(8);

/// Total duration to repeat the settled contact snapshot after the last update.
pub const DEFAULT_SETTLE_REPEAT_WINDOW: Duration = Duration::from_millis(50);

/// Initial reconnect delay after a failed or closed sender session.
pub const DEFAULT_RECONNECT_MIN: Duration = Duration::from_millis(250);

/// Maximum reconnect delay between sender attempts.
pub const DEFAULT_RECONNECT_MAX: Duration = Duration::from_secs(5);

/// Press or release state for a captured mouse button event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonState {
    /// Mouse button pressed.
    Pressed,
    /// Mouse button released.
    Released,
}

impl ButtonState {
    /// Returns `true` when this state represents a pressed button.
    #[must_use]
    pub const fn is_pressed(self) -> bool {
        matches!(self, Self::Pressed)
    }
}

/// Raw capture events pushed from a native Mac input hook into the session
/// driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureInput {
    /// Pointer crossed the shared edge into Windows.
    EdgeCrossed {
        /// Normalized coordinate along the shared display edge.
        edge_pos: EdgePosition,
    },
    /// Keyboard press or release captured on the Mac.
    Key(KeyEvent),
    /// Mouse button press or release captured on the Mac.
    Button {
        /// Target button identifier.
        button: MouseButton,
        /// Pressed or released state.
        state: ButtonState,
        /// Monotonic capture timestamp in microseconds.
        at_us: u64,
    },
    /// Relative pointer delta captured while Windows has focus.
    PointerMove {
        /// Horizontal delta in logical points.
        dx: i16,
        /// Vertical delta in logical points.
        dy: i16,
        /// Monotonic capture timestamp in microseconds.
        at_us: u64,
    },
    /// Scroll wheel delta captured while Windows has focus.
    Wheel {
        /// Horizontal scroll delta.
        dx: i16,
        /// Vertical scroll delta.
        dy: i16,
        /// Monotonic capture timestamp in microseconds.
        at_us: u64,
    },
    /// Trackpad multi-touch snapshot captured on the Mac.
    Contacts {
        /// Active contacts (`0..=5`).
        contacts: Contacts,
        /// Physical trackpad button bitmask.
        buttons: Buttons,
        /// Monotonic capture timestamp in microseconds.
        at_us: u64,
    },
    /// Local emergency release hotkey activated.
    ReleaseGesture,
    /// Operating system reported a local network link change.
    LinkChanged,
    /// Request clean termination of the sender driver.
    Shutdown,
}

/// Bounded sender channel used by native OS callbacks to enqueue
/// [`CaptureInput`].
#[derive(Debug, Clone)]
pub struct SenderHandle {
    tx: mpsc::Sender<CaptureInput>,
}

impl SenderHandle {
    /// Enqueues `input` without blocking, returning `false` when full or
    /// closed.
    #[must_use]
    pub fn try_send(&self, input: CaptureInput) -> bool {
        self.tx.try_send(input).is_ok()
    }
}

/// Receiving half of [`capture_channel`] consumed by the sender driver.
#[derive(Debug)]
pub struct CaptureReceiver {
    rx: mpsc::Receiver<CaptureInput>,
}

impl CaptureReceiver {
    pub(crate) async fn recv(&mut self) -> Option<CaptureInput> {
        self.rx.recv().await
    }

    pub(crate) fn try_recv(&mut self) -> Result<CaptureInput, mpsc::error::TryRecvError> {
        self.rx.try_recv()
    }
}

/// Creates a bounded [`SenderHandle`] / [`CaptureReceiver`] pair.
#[must_use]
pub fn capture_channel(capacity: usize) -> (SenderHandle, CaptureReceiver) {
    let (tx, rx) = mpsc::channel(capacity.max(1));
    (SenderHandle { tx }, CaptureReceiver { rx })
}

/// Handle used by non-async code or signal handlers to stop a running driver.
#[derive(Debug, Clone)]
pub struct ShutdownHandle {
    tx: watch::Sender<bool>,
}

impl ShutdownHandle {
    /// Signals the associated driver loop to stop cleanly.
    pub fn trigger(&self) {
        let _ = self.tx.send(true);
    }

    /// Returns `true` if shutdown was already requested.
    #[must_use]
    pub fn is_triggered(&self) -> bool {
        *self.tx.borrow()
    }
}

/// Receiving half of [`shutdown_channel`] observed by driver loops.
#[derive(Debug, Clone)]
pub struct ShutdownSignal {
    rx: watch::Receiver<bool>,
}

impl ShutdownSignal {
    /// Returns `true` when shutdown has been requested.
    #[must_use]
    pub fn is_triggered(&self) -> bool {
        *self.rx.borrow()
    }

    pub(crate) async fn wait(&mut self) {
        while !*self.rx.borrow() {
            if self.rx.changed().await.is_err() {
                break;
            }
        }
    }
}

/// Creates a [`ShutdownHandle`] / [`ShutdownSignal`] pair.
#[must_use]
pub fn shutdown_channel() -> (ShutdownHandle, ShutdownSignal) {
    let (tx, rx) = watch::channel(false);
    (ShutdownHandle { tx }, ShutdownSignal { rx })
}

/// Mac cursor hiding and warp hooks used by the sender loop.
pub trait CursorControl: Send {
    /// Hides the Mac cursor and locks local pointer movement.
    fn hide_and_dissociate(&mut self);

    /// Shows the Mac cursor and frees local pointer movement.
    fn show(&mut self);

    /// Moves the Mac cursor to `edge_pos` on `edge` and shows it.
    fn warp_and_show(&mut self, edge: Edge, edge_pos: EdgePosition);

    /// Returns the main display size in points.
    fn primary_screen(&self) -> Screen;

    /// Returns the trackpad size in tenths of a millimeter.
    fn pad_size(&self) -> PadSize;

    /// Binds the active session's asynchronous clipboard outbound channel.
    fn attach_clipboard_tx(&mut self, _tx: ClipboardTx) {}

    /// Detaches the active clipboard outbound channel when a session ends.
    fn detach_clipboard_tx(&mut self) {}

    /// Reads an encoded outbound clipboard payload if the local clipboard
    /// changed.
    fn poll_clipboard(&mut self) -> Option<Vec<u8>> {
        None
    }

    /// Applies an encoded clipboard payload received over a bulk stream.
    fn apply_clipboard(&mut self, _payload: &[u8]) {}
}

/// Windows input playback and desktop switch hooks for the receiver loop.
pub trait InputInjector: Send {
    /// Configures receiver geometry from the peer's screen and trackpad sizes
    /// received during session setup.
    fn configure_peer(&mut self, _sender_screen: Screen, _sender_pad: PadSize) {}

    /// Rebinds input handles when Windows switches desktops, such as
    /// `Winlogon`.
    fn ensure_active_desktop(&mut self);

    /// Applies decoded key, button, pointer, wheel, and touch updates.
    fn apply(&mut self, effects: &ReceiverEffects);

    /// Releases every held key, button, and touch point now.
    fn release_all(&mut self);

    /// Moves the Windows cursor to `edge_pos` along `return_edge` on focus
    /// gain.
    fn warp_to_entry(&mut self, return_edge: Edge, edge_pos: EdgePosition);

    /// Checks if the cursor crossed `return_edge` and returns where it crossed.
    fn poll_return_edge(&mut self, return_edge: Edge) -> Option<EdgePosition>;

    /// Binds the active session's asynchronous clipboard outbound channel.
    fn attach_clipboard_tx(&mut self, _tx: ClipboardTx) {}

    /// Detaches the active clipboard outbound channel when a session ends.
    fn detach_clipboard_tx(&mut self) {}

    /// Reads an encoded outbound clipboard payload if the local clipboard
    /// changed.
    fn poll_clipboard(&mut self) -> Option<Vec<u8>> {
        None
    }

    /// Applies an encoded clipboard payload received over a bulk stream.
    fn apply_clipboard(&mut self, _payload: &[u8]) {}
}

/// Settings for the Mac sender loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SenderConfig {
    /// Windows peer address and pinned key.
    pub peer: Peer,
    /// Display edge shared between Mac and Windows.
    pub shared_edge: Edge,
    /// Key translation mode for outgoing key events.
    pub keymap: KeymapMode,
    /// Session settings for the peer link.
    pub session: SessionConfig,
    /// Delay between repeat touch frames after fingers settle.
    pub settle_repeat_interval: Duration,
    /// Time window to repeat the settled touch state.
    pub settle_repeat_window: Duration,
    /// First retry delay after a dropped link.
    pub reconnect_min: Duration,
    /// Longest retry delay between sender runs.
    pub reconnect_max: Duration,
}

impl SenderConfig {
    /// Creates sender settings targeting `peer` on `shared_edge` with default
    /// transport timings.
    #[must_use]
    pub fn new(peer: Peer, shared_edge: Edge, keymap: KeymapMode) -> Self {
        Self {
            peer,
            shared_edge,
            keymap,
            session: SessionConfig::default(),
            settle_repeat_interval: DEFAULT_SETTLE_REPEAT_INTERVAL,
            settle_repeat_window: DEFAULT_SETTLE_REPEAT_WINDOW,
            reconnect_min: DEFAULT_RECONNECT_MIN,
            reconnect_max: DEFAULT_RECONNECT_MAX,
        }
    }
}

/// Settings for the Windows receiver loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReceiverConfig {
    /// Socket address to bind for incoming links.
    pub bind_addr: SocketAddr,
    /// Windows screen edge that sends focus back to the Mac.
    pub return_edge: Edge,
    /// Stale key age limit in microseconds.
    pub max_key_age_us: u64,
    /// Link transport settings.
    pub session: SessionConfig,
}

impl ReceiverConfig {
    /// Creates receiver settings listening on `bind_addr` with default timing.
    #[must_use]
    pub fn new(bind_addr: SocketAddr, return_edge: Edge) -> Self {
        Self {
            bind_addr,
            return_edge,
            max_key_age_us: DEFAULT_MAX_KEY_AGE_US,
            session: SessionConfig::default(),
        }
    }
}
