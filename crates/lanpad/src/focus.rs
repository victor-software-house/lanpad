//! Pure focus state machine and Windows receiver state.
//!
//! Transitions follow `model/Focus.tla` with no transport or OS input I/O.

mod receiver;

pub use receiver::{DEFAULT_MAX_KEY_AGE_US, ReceiverEffects, ReceiverState};

use crate::protocol::{
    Buttons, ConnectionId, ContactFrame, Contacts, EdgePosition, Epoch, KeyEvent, KeySet,
    MouseButton, ReturnRequest, StreamMessage,
};

/// Which computer owns input from the Mac keyboard and trackpad.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FocusOwner {
    /// The Mac keeps all local input and renders its cursor.
    #[default]
    Mac,
    /// The Mac swallows local input and forwards events to Windows.
    Pc,
}

/// Cursor visibility and warp action requested by [`FocusMachine::on`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorAction {
    /// Hide the Mac cursor and dissociate cursor movement from pointer
    /// position.
    HideAndDissociate,
    /// Reassociate and show the Mac cursor without warping.
    Show,
    /// Warp the Mac cursor to `edge_pos` along the shared edge and show it.
    WarpAndShow {
        /// Normalized position along the shared screen edge.
        edge_pos: EdgePosition,
    },
}

/// Events fed into [`FocusMachine::on`] on the event-tap thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusEvent {
    /// A new connection to Windows opened (`Connect` in `Focus.tla`).
    Connect,
    /// The active connection closed or died (`MacLoses` in `Focus.tla`).
    ConnectionLost,
    /// The Mac pointer crossed the shared edge (`Cross` in `Focus.tla`).
    EdgeCrossed {
        /// Normalized crossing height along the shared edge.
        edge_pos: EdgePosition,
    },
    /// Windows reported that its pointer reached the return edge (`ReturnEdge`
    /// in `Focus.tla`).
    ReturnRequested {
        /// Connection on which the request arrived.
        conn: ConnectionId,
        /// Tagged request carrying epoch and return position.
        request: ReturnRequest,
    },
    /// The user activated the emergency release gesture on the Mac (`Gesture`
    /// in `Focus.tla`).
    ReleaseGesture,
    /// Keyboard press or release captured at the event tap (`Press` / `Release`
    /// in `Focus.tla`).
    Key(KeyEvent),
    /// Mouse button change captured at the event tap.
    Button {
        /// Target mouse button.
        button: MouseButton,
        /// `true` for press, `false` for release.
        pressed: bool,
        /// Sender timestamp in microseconds.
        at_us: u64,
    },
    /// Relative pointer movement captured at the event tap.
    PointerMove {
        /// Horizontal delta in counts.
        dx: i16,
        /// Vertical delta in counts.
        dy: i16,
        /// Sender timestamp in microseconds.
        at_us: u64,
    },
    /// Scroll wheel delta captured at the event tap.
    Wheel {
        /// Horizontal scroll delta.
        dx: i16,
        /// Vertical scroll delta.
        dy: i16,
        /// Sender timestamp in microseconds.
        at_us: u64,
    },
    /// Trackpad contact snapshot updated (`Touch` / `Lift` in `Focus.tla`).
    ContactsChanged(Contacts),
    /// Periodic or settle-repeat tick asking for a contact datagram (`Snapshot`
    /// in `Focus.tla`).
    SendSnapshot {
        /// Sender monotonic timestamp in microseconds.
        at_us: u64,
        /// Physical trackpad click button state.
        buttons: Buttons,
    },
}

/// Side effects returned by [`FocusMachine::on`] for the caller to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Effects {
    /// Ordered stream message to send over the active connection.
    pub stream: Option<StreamMessage>,
    /// Trackpad snapshot datagram to send over the active connection.
    pub dgram: Option<ContactFrame>,
    /// Mac cursor visibility or warp update.
    pub cursor: Option<CursorAction>,
}

impl Effects {
    /// Empty effect set performing no transport or cursor updates.
    pub const EMPTY: Self = Self {
        stream: None,
        dgram: None,
        cursor: None,
    };
}

/// Pure Mac-side focus coordinator matching `model/Focus.tla`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusMachine {
    focus: FocusOwner,
    epoch: Epoch,
    conn: Option<ConnectionId>,
    next_conn: ConnectionId,
    pc_held: KeySet,
    touch: Contacts,
    seq: u32,
    sent: u32,
}

impl Default for FocusMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl FocusMachine {
    /// Creates a new focus machine in `Init`: Mac focus, epoch `0`, no
    /// connection.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            focus: FocusOwner::Mac,
            epoch: 0,
            conn: None,
            next_conn: 1,
            pc_held: KeySet::new(),
            touch: Contacts::new(),
            seq: 0,
            sent: 0,
        }
    }

    /// Returns the current focus owner.
    #[must_use]
    pub const fn focus(&self) -> FocusOwner {
        self.focus
    }

    /// Returns `true` when the event tap should swallow local Mac input.
    #[must_use]
    pub const fn swallows_local_input(&self) -> bool {
        matches!(self.focus, FocusOwner::Pc)
    }

    /// Returns the current focus epoch.
    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// Returns the active connection identifier, if connected.
    #[must_use]
    pub const fn conn(&self) -> Option<ConnectionId> {
        self.conn
    }

    /// Returns the keys pressed while Windows owns focus.
    #[must_use]
    pub const fn pc_held(&self) -> &KeySet {
        &self.pc_held
    }

    /// Returns the latest trackpad contacts known to the coordinator.
    #[must_use]
    pub const fn touch(&self) -> &Contacts {
        &self.touch
    }

    /// Returns the last datagram sequence number sent in the current epoch.
    #[must_use]
    pub const fn seq(&self) -> u32 {
        self.seq
    }

    /// Returns the number of key stream messages sent in the current epoch.
    #[must_use]
    pub const fn sent(&self) -> u32 {
        self.sent
    }

    /// Processes `event` and returns the effects for the caller to apply.
    pub fn on(&mut self, event: FocusEvent) -> Effects {
        match event {
            FocusEvent::Connect => self.handle_connect(),
            FocusEvent::ConnectionLost => self.handle_connection_lost(),
            FocusEvent::EdgeCrossed { edge_pos } => self.handle_edge_crossed(edge_pos),
            FocusEvent::ReturnRequested { conn, request } => {
                self.handle_return_requested(conn, request)
            }
            FocusEvent::ReleaseGesture => self.handle_release_gesture(),
            FocusEvent::Key(key_event) => self.handle_key(key_event),
            FocusEvent::Button {
                button,
                pressed,
                at_us,
            } => self.forward_when_pc(StreamMessage::Button {
                button,
                pressed,
                at_us,
            }),
            FocusEvent::PointerMove { dx, dy, at_us } => {
                self.forward_when_pc(StreamMessage::PointerMove { dx, dy, at_us })
            }
            FocusEvent::Wheel { dx, dy, at_us } => {
                self.forward_when_pc(StreamMessage::Wheel { dx, dy, at_us })
            }
            FocusEvent::ContactsChanged(contacts) => {
                self.touch = contacts;
                Effects::default()
            }
            FocusEvent::SendSnapshot { at_us, buttons } => {
                self.handle_send_snapshot(at_us, buttons)
            }
        }
    }

    fn new_epoch(&mut self, to: FocusOwner) {
        self.focus = to;
        self.epoch = self.epoch.saturating_add(1);
        self.pc_held.clear();
        self.seq = 0;
        self.sent = 0;
    }

    const fn handle_connect(&mut self) -> Effects {
        if self.conn.is_some() {
            return Effects::EMPTY;
        }
        let id = self.next_conn;
        self.conn = Some(id);
        self.next_conn = id.saturating_add(1);
        Effects::EMPTY
    }

    fn handle_connection_lost(&mut self) -> Effects {
        if self.conn.is_none() {
            return Effects::default();
        }
        self.conn = None;
        if self.focus == FocusOwner::Pc {
            self.new_epoch(FocusOwner::Mac);
            return Effects {
                cursor: Some(CursorAction::Show),
                ..Effects::default()
            };
        }
        Effects::default()
    }

    fn handle_edge_crossed(&mut self, edge_pos: EdgePosition) -> Effects {
        if self.focus != FocusOwner::Mac || self.conn.is_none() {
            return Effects::default();
        }
        self.new_epoch(FocusOwner::Pc);
        Effects {
            stream: Some(StreamMessage::Enter {
                epoch: self.epoch,
                edge_pos,
            }),
            dgram: None,
            cursor: Some(CursorAction::HideAndDissociate),
        }
    }

    fn handle_return_requested(&mut self, conn: ConnectionId, request: ReturnRequest) -> Effects {
        if self.focus != FocusOwner::Pc || self.conn != Some(conn) || self.epoch != request.epoch {
            return Effects::default();
        }
        let leaving_epoch = self.epoch;
        self.new_epoch(FocusOwner::Mac);
        Effects {
            stream: Some(StreamMessage::Leave {
                epoch: leaving_epoch,
            }),
            dgram: None,
            cursor: Some(CursorAction::WarpAndShow {
                edge_pos: request.edge_pos,
            }),
        }
    }

    fn handle_release_gesture(&mut self) -> Effects {
        if self.focus != FocusOwner::Pc {
            return Effects::default();
        }
        let leaving_epoch = self.epoch;
        self.new_epoch(FocusOwner::Mac);
        Effects {
            stream: Some(StreamMessage::Leave {
                epoch: leaving_epoch,
            }),
            dgram: None,
            cursor: Some(CursorAction::Show),
        }
    }

    fn handle_key(&mut self, key_event: KeyEvent) -> Effects {
        if self.focus != FocusOwner::Pc {
            return Effects::default();
        }
        match key_event {
            KeyEvent::Down { usage, at_us: _ } => self.handle_key_down(usage, key_event),
            KeyEvent::Up { usage, at_us: _ } => self.handle_key_up(usage, key_event),
        }
    }

    fn handle_key_down(&mut self, usage: u16, key_event: KeyEvent) -> Effects {
        let Ok(true) = self.pc_held.insert(usage) else {
            return Effects::default();
        };
        self.sent = self.sent.saturating_add(1);
        Effects {
            stream: Some(StreamMessage::Key(key_event)),
            ..Effects::default()
        }
    }

    fn handle_key_up(&mut self, usage: u16, key_event: KeyEvent) -> Effects {
        if !self.pc_held.remove(usage) {
            return Effects::default();
        }
        self.sent = self.sent.saturating_add(1);
        Effects {
            stream: Some(StreamMessage::Key(key_event)),
            ..Effects::default()
        }
    }

    const fn forward_when_pc(&self, msg: StreamMessage) -> Effects {
        if !matches!(self.focus, FocusOwner::Pc) {
            return Effects::EMPTY;
        }
        Effects {
            stream: Some(msg),
            dgram: None,
            cursor: None,
        }
    }

    const fn handle_send_snapshot(&mut self, at_us: u64, buttons: Buttons) -> Effects {
        if !matches!(self.focus, FocusOwner::Pc) {
            return Effects::EMPTY;
        }
        self.seq = self.seq.saturating_add(1);
        Effects {
            stream: None,
            dgram: Some(ContactFrame {
                epoch: self.epoch,
                seq: self.seq,
                at_us,
                sent_keys: self.sent,
                contacts: self.touch,
                buttons,
                keys_held: self.pc_held,
            }),
            cursor: None,
        }
    }
}
