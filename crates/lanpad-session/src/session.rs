use std::fmt::{Debug, Formatter, Result as FmtResult};
use std::io;
use std::net::{SocketAddr, UdpSocket as StdUdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use lanpad_protocol::protocol::{
    ContactFrame, Decode, Encode, ReturnRequest, Setup, StreamMessage,
};
use quinn::{
    ClientConfig, Connection, Endpoint, Incoming, ReadError, ReadExactError, ReadToEndError,
    RecvStream, SendStream, ServerConfig, TokioRuntime, WriteError,
};
use rustls::pki_types::CertificateDer;
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{sleep, timeout};

use crate::bulk::{
    BULK_HEADER_LEN, BulkInbox, MAX_BULK_PAYLOAD_BYTES, decode_bulk_frame_async,
    encode_bulk_frame_async,
};
use crate::config::{Peer, SessionConfig, build_endpoint_config, build_transport_config};
use crate::error::SessionError;
use crate::identity::{Identity, PublicKey};
use crate::tls::{build_client_crypto, build_server_crypto};

const MAX_CONTROL_FRAME_BYTES: usize = 64 * 1024;
const HIGH_STREAM_PRIORITY: i32 = i32::MAX;
const LOW_STREAM_PRIORITY: i32 = i32::MIN;
const KEY_STREAM_READ_LIMIT: usize = MAX_CONTROL_FRAME_BYTES;
const CONTROL_STREAM_MAGIC: u8 = 0x4c;
const CONTROL_STREAM_ACK: u8 = 0x41;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_PENDING_HANDSHAKES: usize = 32;
const READY_SESSION_CAPACITY: usize = 16;

/// Bound server endpoint accepting mutually authenticated peer sessions.
pub struct Server {
    endpoint: Endpoint,
    ready_rx: mpsc::Receiver<Session>,
    accept_task: JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.accept_task.abort();
    }
}

impl Debug for Server {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        f.debug_struct("Server")
            .field("local_addr", &self.endpoint.local_addr())
            .finish_non_exhaustive()
    }
}

impl Server {
    /// Binds a server endpoint on `bind_addr`, accepting only peers in
    /// `trusted`.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] if `trusted` is empty, TLS setup fails, or
    /// binding fails.
    pub fn bind(
        bind_addr: SocketAddr,
        me: &Identity,
        trusted: &[PublicKey],
        config: SessionConfig,
    ) -> Result<Self, SessionError> {
        let crypto = build_server_crypto(me, trusted)?;
        let mut server_cfg = ServerConfig::with_crypto(Arc::new(crypto));
        server_cfg.transport_config(build_transport_config(&config)?);
        let socket = StdUdpSocket::bind(bind_addr)?;
        let endpoint = Endpoint::new(
            build_endpoint_config(),
            Some(server_cfg),
            socket,
            Arc::new(TokioRuntime),
        )?;
        let (ready_tx, ready_rx) = mpsc::channel(READY_SESSION_CAPACITY);
        let accept_task = tokio::spawn(run_accept_loop(endpoint.clone(), config, ready_tx));
        Ok(Self {
            endpoint,
            ready_rx,
            accept_task,
        })
    }

    /// Returns the local UDP socket address bound by this server.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Io`] if querying the OS socket fails.
    pub fn local_addr(&self) -> Result<SocketAddr, SessionError> {
        Ok(self.endpoint.local_addr()?)
    }

    /// Accepts the next authenticated [`Session`] from a paired peer.
    ///
    /// Failed, untrusted, or stalled handshakes are discarded without stopping
    /// the listener, and concurrent trusted peers carry over across calls.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] if the server endpoint closes.
    pub async fn accept(&mut self) -> Result<Session, SessionError> {
        self.ready_rx.recv().await.ok_or_else(|| {
            io::Error::new(io::ErrorKind::BrokenPipe, "server endpoint closed").into()
        })
    }

    /// Closes the server endpoint and rejects further connections.
    pub fn close(&self) {
        self.endpoint.close(0_u32.into(), b"server shutdown");
        self.accept_task.abort();
    }
}

async fn run_accept_loop(
    endpoint: Endpoint,
    config: SessionConfig,
    ready_tx: mpsc::Sender<Session>,
) {
    let mut pending = JoinSet::new();
    loop {
        tokio::select! {
            maybe_incoming = endpoint.accept(), if pending.len() < MAX_PENDING_HANDSHAKES => {
                let Some(incoming) = maybe_incoming else {
                    break;
                };
                let _ = pending.spawn(timeout(
                    HANDSHAKE_TIMEOUT,
                    establish_server_session(incoming, config),
                ));
            }
            Some(done) = pending.join_next(), if !pending.is_empty() => {
                if let Ok(Ok(Ok(session))) = done
                    && ready_tx.send(session).await.is_err()
                {
                    break;
                }
            }
        }
    }
}

async fn establish_server_session(
    incoming: Incoming,
    config: SessionConfig,
) -> Result<Session, SessionError> {
    let conn = incoming.await?;
    let (mut send, mut recv) = conn.accept_bi().await?;
    let _ = send.set_priority(HIGH_STREAM_PRIORITY);
    let mut magic = [0_u8; 1];
    recv.read_exact(&mut magic).await.map_err(map_read_err)?;
    if magic != [CONTROL_STREAM_MAGIC] {
        conn.close(0_u32.into(), b"invalid control preface");
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid control preface").into());
    }
    send.write_all(&[CONTROL_STREAM_ACK])
        .await
        .map_err(map_write_err)?;
    Ok(Session {
        conn,
        ctrl_tx: send,
        ctrl_rx: recv,
        endpoint: None,
        config,
    })
}

/// Connects to `peer` using default [`SessionConfig`] settings.
///
/// # Errors
///
/// Returns [`SessionError`] if UDP setup, key verification, or stream setup
/// fails.
pub async fn connect(me: &Identity, peer: &Peer) -> Result<Session, SessionError> {
    connect_with_config(me, peer, SessionConfig::default()).await
}

/// Connects to `peer` using custom [`SessionConfig`] settings.
///
/// # Errors
///
/// Returns [`SessionError`] if UDP setup, key verification, or stream setup
/// fails.
pub async fn connect_with_config(
    me: &Identity,
    peer: &Peer,
    config: SessionConfig,
) -> Result<Session, SessionError> {
    let crypto = build_client_crypto(me, peer.key)?;
    let mut client_cfg = ClientConfig::new(Arc::new(crypto));
    client_cfg.transport_config(build_transport_config(&config)?);

    let bind_addr = if peer.addr.is_ipv6() {
        SocketAddr::from(([0_u16; 8], 0))
    } else {
        SocketAddr::from(([0_u8; 4], 0))
    };
    let socket = StdUdpSocket::bind(bind_addr)?;
    let mut endpoint = Endpoint::new(
        build_endpoint_config(),
        None,
        socket,
        Arc::new(TokioRuntime),
    )?;
    endpoint.set_default_client_config(client_cfg);

    let conn = endpoint.connect(peer.addr, "lanpad.local")?.await?;
    let (mut send, mut recv) = conn.open_bi().await?;
    let _ = send.set_priority(HIGH_STREAM_PRIORITY);
    send.write_all(&[CONTROL_STREAM_MAGIC])
        .await
        .map_err(map_write_err)?;
    let mut ack = [0_u8; 1];
    recv.read_exact(&mut ack).await.map_err(map_read_err)?;
    if ack != [CONTROL_STREAM_ACK] {
        conn.close(0_u32.into(), b"invalid control ack");
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid control ack").into());
    }
    Ok(Session {
        conn,
        ctrl_tx: send,
        ctrl_rx: recv,
        endpoint: Some(endpoint),
        config,
    })
}

/// Binds on `bind_addr` and accepts one authenticated session from `trusted`.
///
/// # Errors
///
/// Returns [`SessionError`] if binding, authentication, or stream setup fails.
pub async fn accept(
    bind_addr: SocketAddr,
    me: &Identity,
    trusted: &[PublicKey],
) -> Result<Session, SessionError> {
    let mut server = Server::bind(bind_addr, me, trusted, SessionConfig::default())?;
    let mut session = server.accept().await?;
    server.accept_task.abort();
    session.endpoint = Some(server.endpoint.clone());
    Ok(session)
}

fn map_write_err(err: WriteError) -> SessionError {
    if let WriteError::ConnectionLost(conn_err) = err {
        SessionError::Connection(conn_err)
    } else {
        SessionError::Write(err)
    }
}

fn map_read_err(err: ReadExactError) -> SessionError {
    if let ReadExactError::ReadError(ReadError::ConnectionLost(conn_err)) = err {
        SessionError::Connection(conn_err)
    } else {
        SessionError::ReadExact(err)
    }
}

/// Authenticated session separating ordered keys, datagram contacts, and
/// rate-capped bulk streams.
pub struct Session {
    conn: Connection,
    ctrl_tx: SendStream,
    ctrl_rx: RecvStream,
    endpoint: Option<Endpoint>,
    config: SessionConfig,
}

impl Debug for Session {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        f.debug_struct("Session")
            .field("remote_addr", &self.conn.remote_address())
            .finish_non_exhaustive()
    }
}

impl Session {
    /// Returns the remote UDP address of the connected peer.
    #[must_use]
    pub fn remote_addr(&self) -> SocketAddr {
        self.conn.remote_address()
    }

    /// Returns the verified certificate fingerprint of the remote peer, if
    /// present.
    #[must_use]
    pub fn peer_key(&self) -> Option<PublicKey> {
        let boxed = self.conn.peer_identity()?;
        let certs = boxed.downcast::<Vec<CertificateDer<'static>>>().ok()?;
        let leaf = certs.first()?;
        Some(PublicKey::from_cert_der(leaf.as_ref()))
    }

    /// Sends a [`Setup`] message on the highest-priority control stream.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] on frame size overflow or stream write error.
    pub async fn send_setup(&mut self, msg: &Setup) -> Result<(), SessionError> {
        write_framed(&mut self.ctrl_tx, msg).await
    }

    /// Receives a [`Setup`] message from the highest-priority control stream.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] on closed stream, oversized frame, or decode
    /// error.
    pub async fn recv_setup(&mut self) -> Result<Setup, SessionError> {
        read_framed(&mut self.ctrl_rx).await
    }

    /// Sends an ordered key, button, pointer, or focus control message.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] on frame size overflow or stream write error.
    pub async fn send_stream(&mut self, msg: &StreamMessage) -> Result<(), SessionError> {
        write_framed(&mut self.ctrl_tx, msg).await
    }

    /// Receives an ordered key, button, pointer, or focus control message.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] on closed stream, oversized frame, or decode
    /// error.
    pub async fn recv_stream(&mut self) -> Result<StreamMessage, SessionError> {
        read_framed(&mut self.ctrl_rx).await
    }

    /// Sends a tagged [`ReturnRequest`] on the return control stream.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] on frame size overflow or stream write error.
    pub async fn send_return(&mut self, req: &ReturnRequest) -> Result<(), SessionError> {
        write_framed(&mut self.ctrl_tx, req).await
    }

    /// Receives a tagged [`ReturnRequest`] from the return control stream.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] on closed stream, oversized frame, or decode
    /// error.
    pub async fn recv_return(&mut self) -> Result<ReturnRequest, SessionError> {
        read_framed(&mut self.ctrl_rx).await
    }

    /// Sends one [`ContactFrame`] snapshot as an unreliable datagram.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::SendDatagram`] if datagrams are disabled or
    /// closed.
    pub fn send_contact_frame(&self, frame: &ContactFrame) -> Result<(), SessionError> {
        let bytes = frame.to_bytes();
        self.conn.send_datagram(Bytes::from(bytes))?;
        Ok(())
    }

    /// Receives the next [`ContactFrame`] snapshot datagram.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] on connection close or malformed frame decode.
    pub async fn recv_contact_frame(&self) -> Result<ContactFrame, SessionError> {
        let bytes = self.conn.read_datagram().await?;
        Ok(ContactFrame::decode(&bytes)?)
    }

    /// Opens a low-priority bulk stream sender for clipboard or screenshot
    /// bytes.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] if opening the unidirectional stream fails.
    pub async fn open_bulk_sender(&self) -> Result<BulkSender, SessionError> {
        let tx = self.conn.open_uni().await?;
        let _ = tx.set_priority(LOW_STREAM_PRIORITY);
        Ok(BulkSender {
            tx,
            rate_bytes_per_sec: self.config.bulk_rate_bytes_per_sec,
            chunk_bytes: self.config.bulk_chunk_bytes,
            finished: false,
        })
    }

    /// Accepts a bulk stream sent by the peer.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] if accepting the unidirectional stream fails.
    pub async fn accept_bulk(&self) -> Result<BulkReceiver, SessionError> {
        let rx = self.conn.accept_uni().await?;
        Ok(BulkReceiver { rx })
    }

    /// Closes the underlying connection cleanly.
    pub fn close(&self) {
        self.conn.close(0_u32.into(), b"session closed");
        if let Some(ep) = &self.endpoint {
            ep.close(0_u32.into(), b"session closed");
        }
    }

    /// Splits this session into independent channel handles.
    #[must_use]
    pub fn split(self) -> SessionParts {
        SessionParts {
            contacts: ContactChannel {
                conn: self.conn,
                config: self.config,
            },
            control_tx: ControlSender { tx: self.ctrl_tx },
            control_rx: ControlReceiver { rx: self.ctrl_rx },
        }
    }
}

/// Split handles returned by [`Session::split`].
#[derive(Debug)]
pub struct SessionParts {
    /// Cloneable datagram and bulk stream channel.
    pub contacts: ContactChannel,
    /// Ordered sender half of the bidirectional control stream.
    pub control_tx: ControlSender,
    /// Ordered receiver half of the bidirectional control stream.
    pub control_rx: ControlReceiver,
}

/// Cloneable handle for unreliable datagrams and low-priority bulk streams.
#[derive(Clone)]
pub struct ContactChannel {
    conn: Connection,
    config: SessionConfig,
}

impl Debug for ContactChannel {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        f.debug_struct("ContactChannel")
            .field("remote_addr", &self.conn.remote_address())
            .finish_non_exhaustive()
    }
}

impl ContactChannel {
    /// Sends one [`ContactFrame`] as an unreliable datagram.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::SendDatagram`] on datagram failure.
    pub fn send_frame(&self, frame: &ContactFrame) -> Result<(), SessionError> {
        self.conn.send_datagram(Bytes::from(frame.to_bytes()))?;
        Ok(())
    }

    /// Receives the next [`ContactFrame`] datagram.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] on connection close or codec failure.
    pub async fn recv_frame(&self) -> Result<ContactFrame, SessionError> {
        let bytes = self.conn.read_datagram().await?;
        Ok(ContactFrame::decode(&bytes)?)
    }

    /// Opens a rate-capped, lowest-priority bulk stream sender.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] if opening the stream fails.
    pub async fn open_bulk_sender(&self) -> Result<BulkSender, SessionError> {
        let tx = self.conn.open_uni().await?;
        let _ = tx.set_priority(LOW_STREAM_PRIORITY);
        Ok(BulkSender {
            tx,
            rate_bytes_per_sec: self.config.bulk_rate_bytes_per_sec,
            chunk_bytes: self.config.bulk_chunk_bytes,
            finished: false,
        })
    }

    /// Accepts a bulk stream sent by the peer.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] if accepting the stream fails.
    pub async fn accept_bulk(&self) -> Result<BulkReceiver, SessionError> {
        let rx = self.conn.accept_uni().await?;
        Ok(BulkReceiver { rx })
    }

    /// Spawns a cancel-safe [`BulkInbox`] receiving peer bulk streams in the
    /// background with bounded concurrency.
    #[must_use]
    pub fn spawn_bulk_inbox(&self, capacity: usize) -> BulkInbox {
        BulkInbox::spawn(self.clone(), capacity)
    }

    /// Closes the Quick UDP Internet Connections (QUIC) link immediately.
    pub fn close(&self) {
        self.conn.close(0_u32.into(), b"session closed");
    }
}

/// Ordered highest-priority sender half.
pub struct ControlSender {
    tx: SendStream,
}

impl Debug for ControlSender {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        f.debug_struct("ControlSender").finish_non_exhaustive()
    }
}

impl ControlSender {
    /// Sends a [`StreamMessage`] on the ordered stream.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] on write or framing failure.
    pub async fn send_stream(&mut self, msg: &StreamMessage) -> Result<(), SessionError> {
        write_framed(&mut self.tx, msg).await
    }

    /// Sends a [`ReturnRequest`] on the ordered return stream.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] on write or framing failure.
    pub async fn send_return(&mut self, req: &ReturnRequest) -> Result<(), SessionError> {
        write_framed(&mut self.tx, req).await
    }
}

/// Ordered highest-priority receiver half.
pub struct ControlReceiver {
    rx: RecvStream,
}

impl Debug for ControlReceiver {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        f.debug_struct("ControlReceiver").finish_non_exhaustive()
    }
}

impl ControlReceiver {
    /// Receives a [`StreamMessage`] from the ordered stream.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] on closed stream, oversized frame, or decode
    /// error.
    pub async fn recv_stream(&mut self) -> Result<StreamMessage, SessionError> {
        read_framed(&mut self.rx).await
    }

    /// Receives a [`ReturnRequest`] from the ordered return stream.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] on closed stream, oversized frame, or decode
    /// error.
    pub async fn recv_return(&mut self) -> Result<ReturnRequest, SessionError> {
        read_framed(&mut self.rx).await
    }
}

/// Rate-paced, lowest-priority unidirectional sender for bulk clipboard or
/// image payloads.
pub struct BulkSender {
    tx: SendStream,
    rate_bytes_per_sec: usize,
    chunk_bytes: usize,
    finished: bool,
}

impl Drop for BulkSender {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.tx.reset(1_u32.into());
        }
    }
}

impl Debug for BulkSender {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        f.debug_struct("BulkSender")
            .field("rate_bytes_per_sec", &self.rate_bytes_per_sec)
            .field("chunk_bytes", &self.chunk_bytes)
            .finish_non_exhaustive()
    }
}

impl BulkSender {
    /// Encodes and writes `bytes` in chunks (applying optional byte-rate pacing
    /// when configured), then finishes the stream.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] if `bytes` exceeds the maximum payload size or
    /// writing fails.
    pub async fn send_all(mut self, bytes: &[u8]) -> Result<(), SessionError> {
        let frame = encode_bulk_frame_async(bytes).await?;
        let step = self.chunk_bytes.max(1);
        let rate = u128::try_from(self.rate_bytes_per_sec).unwrap_or(u128::MAX);
        let started = Instant::now();
        let mut sent_bytes: u128 = 0;

        for chunk in frame.chunks(step) {
            self.tx.write_all(chunk).await?;
            if rate > 0 {
                sent_bytes = sent_bytes.saturating_add(u128::try_from(chunk.len()).unwrap_or(0));
                if let Some(target_us) = sent_bytes.saturating_mul(1_000_000).checked_div(rate) {
                    let elapsed_us = started.elapsed().as_micros();
                    if target_us > elapsed_us {
                        let wait_us =
                            u64::try_from(target_us.saturating_sub(elapsed_us)).unwrap_or(u64::MAX);
                        sleep(Duration::from_micros(wait_us)).await;
                    }
                }
            }
        }
        let _ = self.tx.finish();
        self.finished = true;
        Ok(())
    }
}

/// Receiver half for one bulk stream.
pub struct BulkReceiver {
    rx: RecvStream,
}

impl Debug for BulkReceiver {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        f.debug_struct("BulkReceiver").finish_non_exhaustive()
    }
}

impl BulkReceiver {
    /// Reads and decodes all payload bytes up to the bulk payload cap (32 MiB).
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::ReadToEnd`] on stream error,
    /// [`SessionError::FrameTooLarge`] over 32 MiB, or [`SessionError::Io`] on
    /// invalid framing.
    pub async fn read_all(mut self) -> Result<Vec<u8>, SessionError> {
        let max_wire = MAX_BULK_PAYLOAD_BYTES.saturating_add(BULK_HEADER_LEN);
        let raw = self.rx.read_to_end(max_wire).await?;
        decode_bulk_frame_async(raw).await
    }

    /// Reads and decodes all payload bytes up to the bulk cap, resetting
    /// `idle_timeout` on each chunk.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Io`] on idle timeout or invalid framing,
    /// [`SessionError::FrameTooLarge`] over 32 MiB, or
    /// [`SessionError::ReadToEnd`] on stream failure.
    pub async fn read_all_with_idle_timeout(
        mut self,
        idle_timeout: Duration,
    ) -> Result<Vec<u8>, SessionError> {
        let max_wire = MAX_BULK_PAYLOAD_BYTES.saturating_add(BULK_HEADER_LEN);
        let mut out = Vec::new();
        loop {
            let Ok(chunk_res) = timeout(idle_timeout, self.rx.read_chunk(64 * 1024, true)).await
            else {
                return Err(SessionError::Io(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "bulk stream read idle timeout",
                )));
            };
            let Some(chunk) = chunk_res.map_err(ReadToEndError::Read)? else {
                return decode_bulk_frame_async(out).await;
            };
            let next_len = out.len().saturating_add(chunk.bytes.len());
            if next_len > max_wire {
                return Err(SessionError::FrameTooLarge {
                    len: next_len,
                    max: MAX_BULK_PAYLOAD_BYTES,
                });
            }
            out.extend_from_slice(&chunk.bytes);
        }
    }
}

async fn write_framed<T: Encode + Sync>(tx: &mut SendStream, msg: &T) -> Result<(), SessionError> {
    let encoded = msg.to_bytes();
    if encoded.len() > MAX_CONTROL_FRAME_BYTES {
        return Err(SessionError::FrameTooLarge {
            len: encoded.len(),
            max: MAX_CONTROL_FRAME_BYTES,
        });
    }
    let Ok(len) = u32::try_from(encoded.len()) else {
        return Err(SessionError::FrameTooLarge {
            len: encoded.len(),
            max: MAX_CONTROL_FRAME_BYTES,
        });
    };
    tx.write_all(&len.to_le_bytes()).await?;
    tx.write_all(&encoded).await?;
    Ok(())
}

async fn read_framed<T: Decode>(rx: &mut RecvStream) -> Result<T, SessionError> {
    let mut len_buf = [0_u8; 4];
    rx.read_exact(&mut len_buf).await?;
    let raw_len = u32::from_le_bytes(len_buf);
    let Ok(len) = usize::try_from(raw_len) else {
        return Err(SessionError::FrameTooLarge {
            len: usize::MAX,
            max: MAX_CONTROL_FRAME_BYTES,
        });
    };
    if len > KEY_STREAM_READ_LIMIT {
        return Err(SessionError::FrameTooLarge {
            len,
            max: KEY_STREAM_READ_LIMIT,
        });
    }
    let mut buf = vec![0_u8; len];
    rx.read_exact(&mut buf).await?;
    Ok(T::decode(&buf)?)
}
