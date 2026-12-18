//! Encrypted input sessions with pinned peer keys.
//!
//! Uses Quick UDP Internet Connections (QUIC) via `quinn`.
//! Each peer checks the other key in Transport Layer Security (TLS 1.3).
//! Input streams get top priority while bulk data stays capped.

mod bulk;
mod config;
pub mod driver;
mod error;
mod identity;
mod session;
pub mod store;
mod tls;

pub use bulk::{BulkInbox, decode_bulk_frame, encode_bulk_frame};
pub use config::{
    DEFAULT_BULK_CHUNK_BYTES, DEFAULT_BULK_RATE_BYTES_PER_SEC, DEFAULT_IDLE_TIMEOUT,
    DEFAULT_KEEPALIVE, DEFAULT_PORT, Peer, SessionConfig,
};
pub use error::SessionError;
pub use identity::{Identity, IdentityError, PublicKey};
pub use session::{
    BulkReceiver, BulkSender, ContactChannel, ControlReceiver, ControlSender, Server, Session,
    SessionParts, accept, connect, connect_with_config,
};
pub use store::{AllowedPeers, PeerEntry, PeerStore, StoreError, write_fingerprint};
