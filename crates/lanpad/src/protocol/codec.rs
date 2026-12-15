use core::error::Error;
use core::fmt::{Display, Formatter, Result as FmtResult};

use super::message::{
    Buttons, Contact, ContactFrame, Contacts, KeyEvent, KeySet, MAX_CONTACTS, MAX_HELD_KEYS,
    MouseButton, PadSize, ReturnRequest, Screen, Setup, StreamMessage,
};

const TAG_SETUP_HELLO: u8 = 1;

const TAG_STREAM_ENTER: u8 = 1;
const TAG_STREAM_LEAVE: u8 = 2;
const TAG_STREAM_KEY_DOWN: u8 = 3;
const TAG_STREAM_KEY_UP: u8 = 4;
const TAG_STREAM_BUTTON: u8 = 5;
const TAG_STREAM_POINTER_MOVE: u8 = 6;
const TAG_STREAM_WHEEL: u8 = 7;

const TAG_BUTTON_LEFT: u8 = 1;
const TAG_BUTTON_RIGHT: u8 = 2;
const TAG_BUTTON_MIDDLE: u8 = 3;
const TAG_BUTTON_BACK: u8 = 4;
const TAG_BUTTON_FORWARD: u8 = 5;

const TAG_RETURN_REQUEST: u8 = 1;
const TAG_CONTACT_FRAME: u8 = 1;

/// Error returned when decoding a message fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecError {
    /// Input ended before the full message was read.
    UnexpectedEof,
    /// Unread trailing bytes remained after decoding one message.
    TrailingBytes {
        /// Number of unexpected trailing bytes.
        count: usize,
    },
    /// Unknown discriminant byte in message header or enum field.
    UnknownTag {
        /// Observed discriminant byte.
        tag: u8,
    },
    /// Collection length exceeded the protocol maximum.
    OverCapacity {
        /// Reported element count.
        count: u8,
        /// Allowed protocol maximum.
        max: usize,
    },
    /// Collection contained a duplicate identifier or key.
    DuplicateEntry,
    /// Field held a disallowed, reserved, or non-canonical code.
    MalformedField,
}

impl Display for CodecError {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        match self {
            Self::UnexpectedEof => f.write_str("unexpected end of wire message"),
            Self::TrailingBytes { count } => {
                write!(f, "unexpected {count} trailing byte(s) after message")
            }
            Self::UnknownTag { tag } => write!(f, "unknown message tag {tag}"),
            Self::OverCapacity { count, max } => {
                write!(f, "count {count} exceeds maximum {max}")
            }
            Self::DuplicateEntry => f.write_str("duplicate entry in bounded collection"),
            Self::MalformedField => f.write_str("malformed or non-canonical wire field"),
        }
    }
}

impl Error for CodecError {}

/// Binary encoder that writes messages without I/O.
pub trait Encode {
    /// Writes `self` in little-endian bytes to `out`.
    fn encode(&self, out: &mut Vec<u8>);

    /// Encodes `self` into a new byte vector.
    #[must_use]
    fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.encode(&mut out);
        out
    }
}

/// Binary decoder that reads one message from a slice.
pub trait Decode: Sized {
    /// Decodes one message from `bytes`.
    ///
    /// # Errors
    ///
    /// Returns [`CodecError`] when `bytes` ends early, has trailing bytes, or
    /// is invalid.
    fn decode(bytes: &[u8]) -> Result<Self, CodecError>;
}

struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    const fn new(bytes: &'a [u8]) -> Self {
        Self { rest: bytes }
    }

    fn take<const N: usize>(&mut self) -> Result<[u8; N], CodecError> {
        let Some((head, tail)) = self.rest.split_first_chunk::<N>() else {
            return Err(CodecError::UnexpectedEof);
        };
        self.rest = tail;
        Ok(*head)
    }

    fn read_u8(&mut self) -> Result<u8, CodecError> {
        let [byte] = self.take::<1>()?;
        Ok(byte)
    }

    fn read_bool(&mut self) -> Result<bool, CodecError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(CodecError::MalformedField),
        }
    }

    fn read_u16(&mut self) -> Result<u16, CodecError> {
        Ok(u16::from_le_bytes(self.take::<2>()?))
    }

    fn read_i16(&mut self) -> Result<i16, CodecError> {
        Ok(i16::from_le_bytes(self.take::<2>()?))
    }

    fn read_u32(&mut self) -> Result<u32, CodecError> {
        Ok(u32::from_le_bytes(self.take::<4>()?))
    }

    fn read_u64(&mut self) -> Result<u64, CodecError> {
        Ok(u64::from_le_bytes(self.take::<8>()?))
    }

    const fn finish(self) -> Result<(), CodecError> {
        if self.rest.is_empty() {
            return Ok(());
        }
        Err(CodecError::TrailingBytes {
            count: self.rest.len(),
        })
    }
}

impl Encode for MouseButton {
    fn encode(&self, out: &mut Vec<u8>) {
        let tag = match self {
            Self::Left => TAG_BUTTON_LEFT,
            Self::Right => TAG_BUTTON_RIGHT,
            Self::Middle => TAG_BUTTON_MIDDLE,
            Self::Back => TAG_BUTTON_BACK,
            Self::Forward => TAG_BUTTON_FORWARD,
        };
        out.push(tag);
    }
}

fn decode_button(reader: &mut Reader<'_>) -> Result<MouseButton, CodecError> {
    match reader.read_u8()? {
        TAG_BUTTON_LEFT => Ok(MouseButton::Left),
        TAG_BUTTON_RIGHT => Ok(MouseButton::Right),
        TAG_BUTTON_MIDDLE => Ok(MouseButton::Middle),
        TAG_BUTTON_BACK => Ok(MouseButton::Back),
        TAG_BUTTON_FORWARD => Ok(MouseButton::Forward),
        tag => Err(CodecError::UnknownTag { tag }),
    }
}

impl Encode for Setup {
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Hello {
                version,
                screen,
                pad,
            } => {
                out.push(TAG_SETUP_HELLO);
                out.extend_from_slice(&version.to_le_bytes());
                out.extend_from_slice(&screen.width.to_le_bytes());
                out.extend_from_slice(&screen.height.to_le_bytes());
                out.extend_from_slice(&pad.width.to_le_bytes());
                out.extend_from_slice(&pad.height.to_le_bytes());
            }
        }
    }
}

impl Decode for Setup {
    fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        let mut reader = Reader::new(bytes);
        let setup = match reader.read_u8()? {
            TAG_SETUP_HELLO => {
                let version = reader.read_u16()?;
                let screen = Screen {
                    width: reader.read_u16()?,
                    height: reader.read_u16()?,
                };
                let pad = PadSize {
                    width: reader.read_u16()?,
                    height: reader.read_u16()?,
                };
                Self::Hello {
                    version,
                    screen,
                    pad,
                }
            }
            tag => return Err(CodecError::UnknownTag { tag }),
        };
        reader.finish()?;
        Ok(setup)
    }
}

impl Encode for KeyEvent {
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Down { usage, at_us } => {
                out.push(TAG_STREAM_KEY_DOWN);
                out.extend_from_slice(&usage.to_le_bytes());
                out.extend_from_slice(&at_us.to_le_bytes());
            }
            Self::Up { usage, at_us } => {
                out.push(TAG_STREAM_KEY_UP);
                out.extend_from_slice(&usage.to_le_bytes());
                out.extend_from_slice(&at_us.to_le_bytes());
            }
        }
    }
}

impl Decode for KeyEvent {
    fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        let mut reader = Reader::new(bytes);
        let event = match reader.read_u8()? {
            TAG_STREAM_KEY_DOWN => Self::Down {
                usage: reader.read_u16()?,
                at_us: reader.read_u64()?,
            },
            TAG_STREAM_KEY_UP => Self::Up {
                usage: reader.read_u16()?,
                at_us: reader.read_u64()?,
            },
            tag => return Err(CodecError::UnknownTag { tag }),
        };
        reader.finish()?;
        Ok(event)
    }
}

impl Encode for StreamMessage {
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Enter { epoch, edge_pos } => {
                out.push(TAG_STREAM_ENTER);
                out.extend_from_slice(&epoch.to_le_bytes());
                out.extend_from_slice(&edge_pos.to_le_bytes());
            }
            Self::Leave { epoch } => {
                out.push(TAG_STREAM_LEAVE);
                out.extend_from_slice(&epoch.to_le_bytes());
            }
            Self::Key(event) => event.encode(out),
            Self::Button {
                button,
                pressed,
                at_us,
            } => {
                out.push(TAG_STREAM_BUTTON);
                button.encode(out);
                out.push(u8::from(*pressed));
                out.extend_from_slice(&at_us.to_le_bytes());
            }
            Self::PointerMove { dx, dy, at_us } => {
                out.push(TAG_STREAM_POINTER_MOVE);
                out.extend_from_slice(&dx.to_le_bytes());
                out.extend_from_slice(&dy.to_le_bytes());
                out.extend_from_slice(&at_us.to_le_bytes());
            }
            Self::Wheel { dx, dy, at_us } => {
                out.push(TAG_STREAM_WHEEL);
                out.extend_from_slice(&dx.to_le_bytes());
                out.extend_from_slice(&dy.to_le_bytes());
                out.extend_from_slice(&at_us.to_le_bytes());
            }
        }
    }
}

impl Decode for StreamMessage {
    fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        let mut reader = Reader::new(bytes);
        let msg = match reader.read_u8()? {
            TAG_STREAM_ENTER => Self::Enter {
                epoch: reader.read_u64()?,
                edge_pos: reader.read_u16()?,
            },
            TAG_STREAM_LEAVE => Self::Leave {
                epoch: reader.read_u64()?,
            },
            TAG_STREAM_KEY_DOWN => Self::Key(KeyEvent::Down {
                usage: reader.read_u16()?,
                at_us: reader.read_u64()?,
            }),
            TAG_STREAM_KEY_UP => Self::Key(KeyEvent::Up {
                usage: reader.read_u16()?,
                at_us: reader.read_u64()?,
            }),
            TAG_STREAM_BUTTON => Self::Button {
                button: decode_button(&mut reader)?,
                pressed: reader.read_bool()?,
                at_us: reader.read_u64()?,
            },
            TAG_STREAM_POINTER_MOVE => Self::PointerMove {
                dx: reader.read_i16()?,
                dy: reader.read_i16()?,
                at_us: reader.read_u64()?,
            },
            TAG_STREAM_WHEEL => Self::Wheel {
                dx: reader.read_i16()?,
                dy: reader.read_i16()?,
                at_us: reader.read_u64()?,
            },
            tag => return Err(CodecError::UnknownTag { tag }),
        };
        reader.finish()?;
        Ok(msg)
    }
}

impl Encode for ReturnRequest {
    fn encode(&self, out: &mut Vec<u8>) {
        out.push(TAG_RETURN_REQUEST);
        out.extend_from_slice(&self.epoch.to_le_bytes());
        out.extend_from_slice(&self.edge_pos.to_le_bytes());
    }
}

impl Decode for ReturnRequest {
    fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        let mut reader = Reader::new(bytes);
        let tag = reader.read_u8()?;
        if tag != TAG_RETURN_REQUEST {
            return Err(CodecError::UnknownTag { tag });
        }
        let req = Self {
            epoch: reader.read_u64()?,
            edge_pos: reader.read_u16()?,
        };
        reader.finish()?;
        Ok(req)
    }
}

impl Encode for ContactFrame {
    fn encode(&self, out: &mut Vec<u8>) {
        out.push(TAG_CONTACT_FRAME);
        out.extend_from_slice(&self.epoch.to_le_bytes());
        out.extend_from_slice(&self.seq.to_le_bytes());
        out.extend_from_slice(&self.at_us.to_le_bytes());
        out.extend_from_slice(&self.sent_keys.to_le_bytes());
        let contact_count = u8::try_from(self.contacts.len()).unwrap_or(u8::MAX);
        out.push(contact_count);
        for contact in self.contacts.as_slice() {
            out.push(contact.id);
            out.extend_from_slice(&contact.x.to_le_bytes());
            out.extend_from_slice(&contact.y.to_le_bytes());
        }
        out.push(self.buttons.bits());
        let key_count = u8::try_from(self.keys_held.len()).unwrap_or(u8::MAX);
        out.push(key_count);
        for usage in &self.keys_held {
            out.extend_from_slice(&usage.to_le_bytes());
        }
    }
}

impl Decode for ContactFrame {
    fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        let mut reader = Reader::new(bytes);
        let tag = reader.read_u8()?;
        if tag != TAG_CONTACT_FRAME {
            return Err(CodecError::UnknownTag { tag });
        }
        let epoch = reader.read_u64()?;
        let seq = reader.read_u32()?;
        let at_us = reader.read_u64()?;
        let sent_keys = reader.read_u32()?;

        let contact_count = reader.read_u8()?;
        if usize::from(contact_count) > MAX_CONTACTS {
            return Err(CodecError::OverCapacity {
                count: contact_count,
                max: MAX_CONTACTS,
            });
        }
        let mut contacts = Contacts::new();
        for _ in 0..contact_count {
            contacts.try_push(Contact {
                id: reader.read_u8()?,
                x: reader.read_u16()?,
                y: reader.read_u16()?,
            })?;
        }

        let buttons = Buttons::from_bits(reader.read_u8()?)?;

        let key_count = reader.read_u8()?;
        if usize::from(key_count) > MAX_HELD_KEYS {
            return Err(CodecError::OverCapacity {
                count: key_count,
                max: MAX_HELD_KEYS,
            });
        }
        let mut keys_held = KeySet::new();
        let mut prev_usage: Option<u16> = None;
        for _ in 0..key_count {
            let usage = reader.read_u16()?;
            if let Some(prev) = prev_usage
                && usage <= prev
            {
                return Err(CodecError::MalformedField);
            }
            let _inserted = keys_held.insert(usage)?;
            prev_usage = Some(usage);
        }

        reader.finish()?;
        Ok(Self {
            epoch,
            seq,
            at_us,
            sent_keys,
            contacts,
            buttons,
            keys_held,
        })
    }
}
