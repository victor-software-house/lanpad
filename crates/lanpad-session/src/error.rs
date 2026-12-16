use std::io;

use lanpad_protocol::protocol::CodecError;
use quinn::crypto::rustls::NoInitialCipherSuite;
use quinn::{
    ConnectError, ConnectionError, ReadExactError, ReadToEndError, SendDatagramError, WriteError,
};
use thiserror::Error;

use crate::identity::IdentityError;

/// Error returned when a session call fails.
#[derive(Debug, Error)]
pub enum SessionError {
    /// Socket or disk input/output error.
    #[error("i/o error: {0}")]
    Io(#[from] io::Error),
    /// Peer identity or allowlist failure.
    #[error("identity error: {0}")]
    Identity(#[from] IdentityError),
    /// Transport Layer Security (TLS) error.
    #[error("tls error: {0}")]
    Tls(#[from] rustls::Error),
    /// Connection setup error.
    #[error("connect error: {0}")]
    Connect(#[from] ConnectError),
    /// Active connection closed or failed.
    #[error("connection error: {0}")]
    Connection(#[from] ConnectionError),
    /// Datagram send failed.
    #[error("datagram send failed: {0}")]
    SendDatagram(#[from] SendDatagramError),
    /// Stream write failed.
    #[error("stream write failed: {0}")]
    Write(#[from] WriteError),
    /// Stream read ended early or failed.
    #[error("stream read failed: {0}")]
    ReadExact(#[from] ReadExactError),
    /// Bulk read failed or exceeded its limit.
    #[error("bulk stream read failed: {0}")]
    ReadToEnd(#[from] ReadToEndError),
    /// Initial cipher suite setup failed.
    #[error("crypto error: {0}")]
    Crypto(#[from] NoInitialCipherSuite),
    /// Message encode or decode error.
    #[error("codec error: {0}")]
    Codec(#[from] CodecError),
    /// Frame or payload exceeded the limit.
    #[error("frame length {len} exceeds maximum {max}")]
    FrameTooLarge {
        /// Actual byte count.
        len: usize,
        /// Configured byte limit.
        max: usize,
    },
    /// Invalid session setting.
    #[error("invalid session setting: {0}")]
    InvalidConfig(&'static str),
}
