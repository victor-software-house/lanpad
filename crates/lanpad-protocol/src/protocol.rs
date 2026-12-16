//! Message types and binary encoding for input sharing.
//!
//! Types here serialize in memory with no I/O.

mod codec;
mod message;

pub use codec::{CodecError, Decode, Encode};
pub use message::{
    Buttons, ConnectionId, Contact, ContactFrame, Contacts, EdgePosition, Epoch, KeyEvent, KeySet,
    MAX_CONTACTS, MAX_HELD_KEYS, MouseButton, PROTOCOL_VERSION, PadSize, ReturnRequest, Screen,
    Setup, StreamMessage,
};
