use crate::protocol::{
    Buttons, ConnectionId, ContactFrame, Contacts, EdgePosition, Epoch, KeyEvent, KeySet,
    MouseButton, ReturnRequest, StreamMessage,
};

/// Default age limit (250 ms) beyond which a delayed key press is dropped.
pub const DEFAULT_MAX_KEY_AGE_US: u64 = 250_000;

/// Maximum clock skew drift compensated per second (200 ppm).
const MAX_CLOCK_DRIFT_PPM: i128 = 200;

/// Input injection actions emitted by [`ReceiverState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReceiverEffects {
    /// Release every held key, button, and contact before any other effect in
    /// this step.
    pub release_all: bool,
    /// Single key press to inject.
    pub key_down: Option<u16>,
    /// Single key release to inject.
    pub key_up: Option<u16>,
    /// Keys to press again after a matching resync snapshot.
    pub resync_keys: KeySet,
    /// Mouse button update to apply.
    pub button: Option<(MouseButton, bool)>,
    /// Relative pointer movement to inject.
    pub pointer_move: Option<(i16, i16)>,
    /// Scroll wheel delta to inject.
    pub wheel: Option<(i16, i16)>,
    /// Updated trackpad contacts to inject when `Some`.
    pub contacts: Option<Contacts>,
    /// Updated contact button bitmask to apply with `contacts`.
    pub contact_buttons: Option<Buttons>,
}

impl ReceiverEffects {
    /// Empty receiver effect set performing no input injection.
    pub const EMPTY: Self = Self {
        release_all: false,
        key_down: None,
        key_up: None,
        resync_keys: KeySet::new(),
        button: None,
        pointer_move: None,
        wheel: None,
        contacts: None,
        contact_buttons: None,
    };
}

/// Pure Windows receiver state matching `win` in `model/Focus.tla`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReceiverState {
    conn: Option<ConnectionId>,
    active: Option<Epoch>,
    held_keys: KeySet,
    contacts: Contacts,
    last_seq: u32,
    got_keys: u32,
    resync: bool,
    min_clock_offset_us: Option<i128>,
    last_recv_at_us: Option<u64>,
    last_fresh_recv_at_us: Option<u64>,
    drift_window_start_us: Option<u64>,
    drift_window_min_offset_us: Option<i128>,
    max_key_age_us: u64,
}

impl Default for ReceiverState {
    fn default() -> Self {
        Self::new()
    }
}

impl ReceiverState {
    /// Creates an idle receiver state with [`DEFAULT_MAX_KEY_AGE_US`].
    #[must_use]
    pub const fn new() -> Self {
        Self::with_max_key_age_us(DEFAULT_MAX_KEY_AGE_US)
    }

    /// Creates an idle receiver state with a custom key age limit in
    /// microseconds.
    #[must_use]
    pub const fn with_max_key_age_us(max_key_age_us: u64) -> Self {
        Self {
            conn: None,
            active: None,
            held_keys: KeySet::new(),
            contacts: Contacts::new(),
            last_seq: 0,
            got_keys: 0,
            resync: false,
            min_clock_offset_us: None,
            last_recv_at_us: None,
            last_fresh_recv_at_us: None,
            drift_window_start_us: None,
            drift_window_min_offset_us: None,
            max_key_age_us,
        }
    }

    /// Returns the connection identifier the receiver serves.
    #[must_use]
    pub const fn conn(&self) -> Option<ConnectionId> {
        self.conn
    }

    /// Returns the active focus epoch, or `None` when Windows is idle.
    #[must_use]
    pub const fn active_epoch(&self) -> Option<Epoch> {
        self.active
    }

    /// Returns the keys down on Windows.
    #[must_use]
    pub const fn held_keys(&self) -> &KeySet {
        &self.held_keys
    }

    /// Returns the trackpad contacts down on Windows.
    #[must_use]
    pub const fn contacts(&self) -> &Contacts {
        &self.contacts
    }

    /// Returns the highest contact frame sequence applied in the active epoch.
    #[must_use]
    pub const fn last_seq(&self) -> u32 {
        self.last_seq
    }

    /// Returns the count of key messages applied in the active epoch.
    #[must_use]
    pub const fn got_keys(&self) -> u32 {
        self.got_keys
    }

    /// Returns `true` when waiting for a contact frame to finish stale-key
    /// resync.
    #[must_use]
    pub const fn is_resyncing(&self) -> bool {
        self.resync
    }

    /// Accepts a new connection and drops all state from any prior connection
    /// (`Connect`).
    pub fn on_connect(&mut self, conn: ConnectionId) -> ReceiverEffects {
        let had_held = self.has_held_input();
        self.conn = Some(conn);
        self.reset_session_state();
        ReceiverEffects {
            release_all: had_held,
            ..ReceiverEffects::default()
        }
    }

    /// Handles loss of the active connection and requests releasing everything
    /// (`WinLoses`).
    pub fn on_connection_lost(&mut self) -> ReceiverEffects {
        if self.conn.is_none() {
            return ReceiverEffects::default();
        }
        let had_held = self.has_held_input();
        self.conn = None;
        self.reset_session_state();
        ReceiverEffects {
            release_all: had_held,
            ..ReceiverEffects::default()
        }
    }

    fn has_held_input(&self) -> bool {
        self.active.is_some() || !self.held_keys.is_empty() || !self.contacts.is_empty()
    }

    /// Applies one ordered stream message received on `conn` (`DeliverStream` /
    /// `Apply`).
    pub fn on_stream(
        &mut self,
        conn: ConnectionId,
        msg: StreamMessage,
        recv_at_us: u64,
    ) -> ReceiverEffects {
        if self.conn != Some(conn) {
            return ReceiverEffects::default();
        }
        match msg {
            StreamMessage::Enter { epoch, edge_pos: _ } => {
                self.active = Some(epoch);
                self.last_seq = 0;
                self.got_keys = 0;
                self.min_clock_offset_us = None;
                self.last_recv_at_us = None;
                self.last_fresh_recv_at_us = None;
                self.drift_window_start_us = None;
                self.drift_window_min_offset_us = None;
                ReceiverEffects::default()
            }
            StreamMessage::Leave { epoch: _ } => {
                let had_held = self.active.is_some()
                    || !self.held_keys.is_empty()
                    || !self.contacts.is_empty();
                self.active = None;
                self.held_keys.clear();
                self.contacts.clear();
                self.resync = false;
                ReceiverEffects {
                    release_all: had_held,
                    ..ReceiverEffects::default()
                }
            }
            StreamMessage::Key(key_event) => self.apply_key(key_event, recv_at_us),
            StreamMessage::Button {
                button,
                pressed: true,
                at_us,
            } => self.apply_button_down(button, at_us, recv_at_us),
            StreamMessage::Button {
                button,
                pressed: false,
                at_us,
            } => self.apply_button_up(button, at_us, recv_at_us),
            StreamMessage::PointerMove { dx, dy, at_us } => {
                self.observe_offset(at_us, recv_at_us);
                self.apply_pointer_move(dx, dy)
            }
            StreamMessage::Wheel { dx, dy, at_us } => {
                self.observe_offset(at_us, recv_at_us);
                self.apply_wheel(dx, dy)
            }
        }
    }

    /// Applies one contact snapshot datagram if it matches the active
    /// connection and epoch and advances `last_seq` (`DeliverDgram`).
    pub fn on_datagram(&mut self, conn: ConnectionId, frame: ContactFrame) -> ReceiverEffects {
        if self.conn != Some(conn) || self.active != Some(frame.epoch) || frame.seq <= self.last_seq
        {
            return ReceiverEffects::default();
        }
        self.contacts = frame.contacts;
        self.last_seq = frame.seq;

        let mut effects = ReceiverEffects {
            contacts: Some(frame.contacts),
            contact_buttons: Some(frame.buttons),
            ..ReceiverEffects::default()
        };
        if self.resync && frame.sent_keys == self.got_keys {
            let mut missing = KeySet::new();
            for &usage in &frame.keys_held {
                if !self.held_keys.contains(usage) {
                    let _inserted = missing.insert(usage);
                }
            }
            self.held_keys = frame.keys_held;
            self.resync = false;
            effects.resync_keys = missing;
        }
        effects
    }

    /// Builds a return-edge request tagged with the active epoch
    /// (`RequestReturn`).
    #[must_use]
    pub const fn request_return(&self, edge_pos: EdgePosition) -> Option<ReturnRequest> {
        match (self.conn, self.active) {
            (Some(_), Some(epoch)) => Some(ReturnRequest { epoch, edge_pos }),
            _ => None,
        }
    }

    const fn reset_session_state(&mut self) {
        self.active = None;
        self.held_keys.clear();
        self.contacts.clear();
        self.last_seq = 0;
        self.got_keys = 0;
        self.resync = false;
        self.min_clock_offset_us = None;
        self.last_recv_at_us = None;
        self.last_fresh_recv_at_us = None;
        self.drift_window_start_us = None;
        self.drift_window_min_offset_us = None;
    }

    fn observe_offset(&mut self, sent_at_us: u64, recv_at_us: u64) -> u64 {
        let offset = i128::from(recv_at_us).saturating_sub(i128::from(sent_at_us));
        let prev_floor = self.min_clock_offset_us.unwrap_or(offset);
        let max_allowance = i128::from(self.max_key_age_us / 4).max(1);
        let allowance = self.last_recv_at_us.map_or(1, |last| {
            (i128::from(recv_at_us.saturating_sub(last)).saturating_mul(MAX_CLOCK_DRIFT_PPM)
                / 1_000_000
                + 1)
            .min(max_allowance)
        });
        self.last_recv_at_us = Some(recv_at_us);

        let mut min_offset = self
            .min_clock_offset_us
            .map_or(offset, |prev| prev.saturating_add(allowance).min(offset));

        let max_age = i128::from(self.max_key_age_us);
        let mut age = offset.saturating_sub(min_offset);
        if age > max_age {
            let start = self.drift_window_start_us.get_or_insert(recv_at_us);
            let win_min = self
                .drift_window_min_offset_us
                .map_or(offset, |prev| prev.min(offset));
            self.drift_window_min_offset_us = Some(win_min);
            // Re-anchor only if every event for 2 * max_key_age_us stays
            // shifted AND the shift itself is plausible under
            // MAX_CLOCK_DRIFT_PPM since the last fresh observation.
            if recv_at_us.saturating_sub(*start) >= self.max_key_age_us.saturating_mul(2) {
                let elapsed_since_trusted =
                    recv_at_us.saturating_sub(self.last_fresh_recv_at_us.unwrap_or(*start));
                let max_plausible_drift = i128::from(elapsed_since_trusted)
                    .saturating_mul(MAX_CLOCK_DRIFT_PPM)
                    / 1_000_000
                    + 1;
                if win_min.saturating_sub(prev_floor) <= max_plausible_drift {
                    min_offset = win_min;
                    age = offset.saturating_sub(min_offset);
                    self.last_fresh_recv_at_us = Some(recv_at_us);
                }
                self.drift_window_start_us = None;
                self.drift_window_min_offset_us = None;
            }
        } else {
            self.last_fresh_recv_at_us = Some(recv_at_us);
            self.drift_window_start_us = None;
            self.drift_window_min_offset_us = None;
        }
        self.min_clock_offset_us = Some(min_offset);
        u64::try_from(age).unwrap_or(u64::MAX)
    }

    fn apply_key(&mut self, key_event: KeyEvent, recv_at_us: u64) -> ReceiverEffects {
        let age_us = self.observe_offset(key_event.at_us(), recv_at_us);
        self.got_keys = self.got_keys.saturating_add(1);
        match key_event {
            KeyEvent::Down { usage, at_us: _ } => self.apply_key_down(usage, age_us),
            KeyEvent::Up { usage, at_us: _ } => {
                let _removed = self.held_keys.remove(usage);
                ReceiverEffects {
                    key_up: Some(usage),
                    ..ReceiverEffects::default()
                }
            }
        }
    }

    fn apply_key_down(&mut self, usage: u16, age_us: u64) -> ReceiverEffects {
        if self.active.is_none() {
            return ReceiverEffects::default();
        }
        if age_us > self.max_key_age_us {
            let release_once = !self.resync || !self.held_keys.is_empty();
            self.held_keys.clear();
            self.resync = true;
            return ReceiverEffects {
                release_all: release_once,
                ..ReceiverEffects::default()
            };
        }
        let _inserted = self.held_keys.insert(usage);
        ReceiverEffects {
            key_down: Some(usage),
            ..ReceiverEffects::default()
        }
    }

    fn apply_button_down(
        &mut self,
        button: MouseButton,
        at_us: u64,
        recv_at_us: u64,
    ) -> ReceiverEffects {
        let age_us = self.observe_offset(at_us, recv_at_us);
        if self.active.is_none() || age_us > self.max_key_age_us {
            return ReceiverEffects::EMPTY;
        }
        ReceiverEffects {
            button: Some((button, true)),
            ..ReceiverEffects::EMPTY
        }
    }

    fn apply_button_up(
        &mut self,
        button: MouseButton,
        at_us: u64,
        recv_at_us: u64,
    ) -> ReceiverEffects {
        let _age_us = self.observe_offset(at_us, recv_at_us);
        ReceiverEffects {
            button: Some((button, false)),
            ..ReceiverEffects::EMPTY
        }
    }

    const fn apply_pointer_move(&self, dx: i16, dy: i16) -> ReceiverEffects {
        if self.active.is_none() {
            return ReceiverEffects::EMPTY;
        }
        ReceiverEffects {
            pointer_move: Some((dx, dy)),
            ..ReceiverEffects::EMPTY
        }
    }

    const fn apply_wheel(&self, dx: i16, dy: i16) -> ReceiverEffects {
        if self.active.is_none() {
            return ReceiverEffects::EMPTY;
        }
        ReceiverEffects {
            wheel: Some((dx, dy)),
            ..ReceiverEffects::EMPTY
        }
    }
}
