use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use quinn::congestion::BbrConfig;
use quinn::{ConnectionId, ConnectionIdGenerator, EndpointConfig, TransportConfig, VarInt};

use crate::error::SessionError;
use crate::identity::PublicKey;

/// Default UDP port for `lanpad` sessions.
pub const DEFAULT_PORT: u16 = 24809;

/// Default keepalive interval while connected.
pub const DEFAULT_KEEPALIVE: Duration = Duration::from_secs(5);

/// Default idle timeout before treating a silent peer as disconnected.
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(15);

/// Default byte-rate ceiling for background bulk transfers (`0` = unlimited,
/// governed dynamically by transport congestion control and stream priority).
pub const DEFAULT_BULK_RATE_BYTES_PER_SEC: usize = 0;

/// Default chunk size for rate-paced bulk transfers (256 KiB).
pub const DEFAULT_BULK_CHUNK_BYTES: usize = 256 * 1024;

/// Network address and pinned public key of a peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Peer {
    /// Remote socket address.
    pub addr: SocketAddr,
    /// Pinned key expected from the remote host.
    pub key: PublicKey,
}

/// Settings for transport timing and bulk transfer rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionConfig {
    /// Time between keepalive packets, or `None` to turn them off.
    pub keep_alive_interval: Option<Duration>,
    /// Timeout before treating a silent peer as lost.
    pub max_idle_timeout: Option<Duration>,
    /// Buffer size for incoming contact datagrams.
    pub datagram_receive_buffer_size: usize,
    /// Small send buffer size so unsent frames drop early.
    pub datagram_send_buffer_size: usize,
    /// Optional byte rate cap for bulk streams (`0` disables artificial
    /// pacing).
    pub bulk_rate_bytes_per_sec: usize,
    /// Chunk size per pacing wait.
    pub bulk_chunk_bytes: usize,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            keep_alive_interval: Some(DEFAULT_KEEPALIVE),
            max_idle_timeout: Some(DEFAULT_IDLE_TIMEOUT),
            datagram_receive_buffer_size: 64 * 1024,
            datagram_send_buffer_size: 8 * 1024,
            bulk_rate_bytes_per_sec: DEFAULT_BULK_RATE_BYTES_PER_SEC,
            bulk_chunk_bytes: DEFAULT_BULK_CHUNK_BYTES,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct ZeroLenCidGenerator;

impl ConnectionIdGenerator for ZeroLenCidGenerator {
    fn generate_cid(&mut self) -> ConnectionId {
        ConnectionId::new(&[])
    }

    fn cid_len(&self) -> usize {
        0
    }

    fn cid_lifetime(&self) -> Option<Duration> {
        None
    }
}

pub(crate) fn build_endpoint_config() -> EndpointConfig {
    let mut cfg = EndpointConfig::default();
    cfg.cid_generator(|| Box::new(ZeroLenCidGenerator));
    cfg
}

pub(crate) fn build_transport_config(
    settings: &SessionConfig,
) -> Result<Arc<TransportConfig>, SessionError> {
    let mut cfg = TransportConfig::default();
    cfg.congestion_controller_factory(Arc::new(BbrConfig::default()));
    cfg.send_fairness(false);
    cfg.keep_alive_interval(settings.keep_alive_interval);
    if let Some(timeout) = settings.max_idle_timeout {
        let Ok(ms) = u64::try_from(timeout.as_millis()) else {
            return Err(SessionError::InvalidConfig("idle timeout exceeds u64 ms"));
        };
        let Ok(idle) = VarInt::from_u64(ms) else {
            return Err(SessionError::InvalidConfig(
                "idle timeout exceeds QUIC VarInt",
            ));
        };
        cfg.max_idle_timeout(Some(idle.into()));
    } else {
        cfg.max_idle_timeout(None);
    }
    cfg.datagram_receive_buffer_size(Some(settings.datagram_receive_buffer_size));
    cfg.datagram_send_buffer_size(settings.datagram_send_buffer_size);
    Ok(Arc::new(cfg))
}
