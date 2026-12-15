use core::slice;

use super::codec::CodecError;

/// Current protocol version exchanged during setup.
pub const PROTOCOL_VERSION: u16 = 1;

/// Maximum number of trackpad contacts carried in a single datagram frame.
pub const MAX_CONTACTS: usize = 5;

/// Maximum number of simultaneously held keys reported in a contact frame.
pub const MAX_HELD_KEYS: usize = 32;

/// Focus epoch counter incremented on every ownership change.
pub type Epoch = u64;

/// Monotonic connection identifier assigned by the Mac coordinator.
pub type ConnectionId = u64;

/// Normalized coordinate along the shared edge (`0..=u16::MAX`).
pub type EdgePosition = u16;

/// Display geometry reported during setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Screen {
    /// Width in logical pixels.
    pub width: u16,
    /// Height in logical pixels.
    pub height: u16,
}

/// Physical trackpad size reported during setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PadSize {
    /// Width in tenths of a millimeter.
    pub width: u16,
    /// Height in tenths of a millimeter.
    pub height: u16,
}

/// Setup message exchanged when a session opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setup {
    /// Initial handshake carrying version and device geometry.
    Hello {
        /// Protocol version number.
        version: u16,
        /// Sender screen dimensions.
        screen: Screen,
        /// Sender trackpad dimensions.
        pad: PadSize,
    },
}

/// Key press or release event tagged with a timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEvent {
    /// Key press for a key usage code.
    Down {
        /// Key usage code.
        usage: u16,
        /// Sender monotonic timestamp in microseconds.
        at_us: u64,
    },
    /// Key release for a key usage code.
    Up {
        /// Key usage code.
        usage: u16,
        /// Sender monotonic timestamp in microseconds.
        at_us: u64,
    },
}

impl KeyEvent {
    /// Returns the key usage code for this event.
    #[must_use]
    pub const fn usage(self) -> u16 {
        match self {
            Self::Down { usage, at_us: _ } | Self::Up { usage, at_us: _ } => usage,
        }
    }

    /// Returns the sender timestamp in microseconds.
    #[must_use]
    pub const fn at_us(self) -> u64 {
        match self {
            Self::Down { at_us, usage: _ } | Self::Up { at_us, usage: _ } => at_us,
        }
    }
}

/// Mouse or trackpad button identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    /// Primary button.
    Left,
    /// Secondary button.
    Right,
    /// Middle button.
    Middle,
    /// Browser back button.
    Back,
    /// Browser forward button.
    Forward,
}

impl MouseButton {
    /// Returns the single-bit mask corresponding to this button in [`Buttons`].
    #[must_use]
    pub const fn mask(self) -> Buttons {
        match self {
            Self::Left => Buttons::LEFT,
            Self::Right => Buttons::RIGHT,
            Self::Middle => Buttons::MIDDLE,
            Self::Back => Buttons::BACK,
            Self::Forward => Buttons::FORWARD,
        }
    }
}

/// Ordered control and input messages carried on the Mac-to-Windows stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamMessage {
    /// Windows gained focus for `epoch` at `edge_pos`.
    Enter {
        /// New active focus epoch.
        epoch: Epoch,
        /// Entry point along the shared edge.
        edge_pos: EdgePosition,
    },
    /// Windows lost focus after `epoch`.
    Leave {
        /// Epoch that Windows is leaving.
        epoch: Epoch,
    },
    /// Key press or release event.
    Key(KeyEvent),
    /// Mouse button press or release event.
    Button {
        /// Target mouse button.
        button: MouseButton,
        /// `true` for button press, `false` for release.
        pressed: bool,
        /// Sender monotonic timestamp in microseconds.
        at_us: u64,
    },
    /// Relative pointer movement delta.
    PointerMove {
        /// Horizontal delta in counts.
        dx: i16,
        /// Vertical delta in counts.
        dy: i16,
        /// Sender monotonic timestamp in microseconds.
        at_us: u64,
    },
    /// Scroll wheel delta.
    Wheel {
        /// Horizontal scroll delta.
        dx: i16,
        /// Vertical scroll delta.
        dy: i16,
        /// Sender monotonic timestamp in microseconds.
        at_us: u64,
    },
}

/// Return-edge request sent from Windows to the Mac on the return stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReturnRequest {
    /// Active epoch the Windows receiver is injecting for.
    pub epoch: Epoch,
    /// Normalized cursor position along the return edge.
    pub edge_pos: EdgePosition,
}

/// Single trackpad finger contact in normalized coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Contact {
    /// Finger identifier tracked across frames.
    pub id: u8,
    /// Normalized X position (`0..=u16::MAX`).
    pub x: u16,
    /// Normalized Y position (`0..=u16::MAX`).
    pub y: u16,
}

impl Contact {
    const ZERO: Self = Self { id: 0, x: 0, y: 0 };
}

/// Fixed-capacity snapshot of up to [`MAX_CONTACTS`] active trackpad contacts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Contacts {
    slots: [Contact; MAX_CONTACTS],
    len: u8,
}

impl Default for Contacts {
    fn default() -> Self {
        Self::new()
    }
}

impl Contacts {
    /// Creates an empty contact list.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            slots: [Contact::ZERO; MAX_CONTACTS],
            len: 0,
        }
    }

    /// Builds a contact list from a slice, rejecting duplicates or excess
    /// contacts.
    ///
    /// # Errors
    ///
    /// Returns [`CodecError::OverCapacity`] if `slice` exceeds
    /// [`MAX_CONTACTS`], or [`CodecError::DuplicateEntry`] if two contacts
    /// share an identifier.
    pub fn from_slice(slice: &[Contact]) -> Result<Self, CodecError> {
        let mut contacts = Self::new();
        for &contact in slice {
            contacts.try_push(contact)?;
        }
        Ok(contacts)
    }

    /// Appends a contact if capacity remains and the identifier is unique.
    ///
    /// # Errors
    ///
    /// Returns [`CodecError::OverCapacity`] when full, or
    /// [`CodecError::DuplicateEntry`] if `contact.id` is already present.
    pub fn try_push(&mut self, contact: Contact) -> Result<(), CodecError> {
        if self
            .as_slice()
            .iter()
            .any(|existing| existing.id == contact.id)
        {
            return Err(CodecError::DuplicateEntry);
        }
        let idx = usize::from(self.len);
        if idx >= MAX_CONTACTS {
            let count = u8::try_from(idx.saturating_add(1)).unwrap_or(u8::MAX);
            return Err(CodecError::OverCapacity {
                count,
                max: MAX_CONTACTS,
            });
        }
        self.slots[idx] = contact;
        self.len = self.len.saturating_add(1);
        Ok(())
    }

    /// Removes a contact matching `id`, returning `true` if it was present.
    pub fn remove_id(&mut self, id: u8) -> bool {
        let len = self.len();
        let Some(pos) = self.slots[..len].iter().position(|slot| slot.id == id) else {
            return false;
        };
        let last = len.saturating_sub(1);
        self.slots.copy_within(pos.saturating_add(1)..len, pos);
        self.slots[last] = Contact::ZERO;
        self.len = self.len.saturating_sub(1);
        true
    }

    /// Removes all contacts.
    pub const fn clear(&mut self) {
        self.slots = [Contact::ZERO; MAX_CONTACTS];
        self.len = 0;
    }

    /// Returns the number of stored contacts.
    #[must_use]
    pub fn len(&self) -> usize {
        usize::from(self.len)
    }

    /// Returns `true` if no contacts are present.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns a slice of the stored contacts.
    #[must_use]
    pub fn as_slice(&self) -> &[Contact] {
        &self.slots[..self.len()]
    }
}

/// Bitmask of pressed mouse buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Buttons(u8);

impl Buttons {
    /// No buttons pressed.
    pub const EMPTY: Self = Self(0);
    /// Primary button bit.
    pub const LEFT: Self = Self(1 << 0);
    /// Secondary button bit.
    pub const RIGHT: Self = Self(1 << 1);
    /// Middle button bit.
    pub const MIDDLE: Self = Self(1 << 2);
    /// Back button bit.
    pub const BACK: Self = Self(1 << 3);
    /// Forward button bit.
    pub const FORWARD: Self = Self(1 << 4);

    const ALL_MASK: u8 =
        Self::LEFT.0 | Self::RIGHT.0 | Self::MIDDLE.0 | Self::BACK.0 | Self::FORWARD.0;

    /// Constructs a [`Buttons`] value if only defined button bits are set.
    ///
    /// # Errors
    ///
    /// Returns [`CodecError::MalformedField`] if reserved upper bits are set.
    pub const fn from_bits(bits: u8) -> Result<Self, CodecError> {
        if bits & !Self::ALL_MASK != 0 {
            return Err(CodecError::MalformedField);
        }
        Ok(Self(bits))
    }

    /// Returns the underlying bit representation.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Returns `true` if every bit in `other` is set in `self`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Sets every bit present in `other`.
    pub const fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    /// Clears every bit present in `other`.
    pub const fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }
}

/// Sorted, unique set of up to [`MAX_HELD_KEYS`] key codes held at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeySet {
    usages: [u16; MAX_HELD_KEYS],
    len: u8,
}

impl Default for KeySet {
    fn default() -> Self {
        Self::new()
    }
}

impl KeySet {
    /// Creates an empty key set.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            usages: [0; MAX_HELD_KEYS],
            len: 0,
        }
    }

    /// Returns `true` if `usage` is present.
    #[must_use]
    pub fn contains(&self, usage: u16) -> bool {
        self.as_slice().binary_search(&usage).is_ok()
    }

    /// Inserts `usage`, maintaining sorted order.
    ///
    /// Returns `Ok(true)` if inserted, or `Ok(false)` if already present.
    ///
    /// # Errors
    ///
    /// Returns [`CodecError::OverCapacity`] when the set already has
    /// [`MAX_HELD_KEYS`] keys.
    pub fn insert(&mut self, usage: u16) -> Result<bool, CodecError> {
        match self.as_slice().binary_search(&usage) {
            Ok(_) => Ok(false),
            Err(pos) => {
                let len = self.len();
                if len >= MAX_HELD_KEYS {
                    let count = u8::try_from(len.saturating_add(1)).unwrap_or(u8::MAX);
                    return Err(CodecError::OverCapacity {
                        count,
                        max: MAX_HELD_KEYS,
                    });
                }
                self.usages.copy_within(pos..len, pos.saturating_add(1));
                self.usages[pos] = usage;
                self.len = self.len.saturating_add(1);
                Ok(true)
            }
        }
    }

    /// Removes `usage`, returning `true` if it was present.
    pub fn remove(&mut self, usage: u16) -> bool {
        let Ok(pos) = self.as_slice().binary_search(&usage) else {
            return false;
        };
        let len = self.len();
        let last = len.saturating_sub(1);
        self.usages.copy_within(pos.saturating_add(1)..len, pos);
        self.usages[last] = 0;
        self.len = self.len.saturating_sub(1);
        true
    }

    /// Removes all keys.
    pub const fn clear(&mut self) {
        self.usages = [0; MAX_HELD_KEYS];
        self.len = 0;
    }

    /// Returns the number of held keys.
    #[must_use]
    pub fn len(&self) -> usize {
        usize::from(self.len)
    }

    /// Returns `true` if no keys are held.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns the sorted usage codes of keys pressed.
    #[must_use]
    pub fn as_slice(&self) -> &[u16] {
        &self.usages[..self.len()]
    }

    /// Iterates over the pressed usage codes in sorted order.
    pub fn iter(&self) -> slice::Iter<'_, u16> {
        self.as_slice().iter()
    }
}

impl<'a> IntoIterator for &'a KeySet {
    type Item = &'a u16;
    type IntoIter = slice::Iter<'a, u16>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// Trackpad contact and held-key snapshot sent in one datagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContactFrame {
    /// Focus epoch in which this snapshot was captured.
    pub epoch: Epoch,
    /// Monotonic datagram sequence number within `epoch`.
    pub seq: u32,
    /// Sender monotonic timestamp in microseconds.
    pub at_us: u64,
    /// Number of key stream messages the Mac had sent in `epoch`.
    pub sent_keys: u32,
    /// Active fingers on the trackpad.
    pub contacts: Contacts,
    /// Current button bitmask.
    pub buttons: Buttons,
    /// Keys held for Windows in `epoch`.
    pub keys_held: KeySet,
}
