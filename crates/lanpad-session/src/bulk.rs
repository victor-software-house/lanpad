use std::fmt::{Debug, Formatter, Result as FmtResult};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use lz4_flex::block::{compress as lz4_compress, decompress as lz4_decompress};
use tokio::sync::{Semaphore, mpsc};
use tokio::task::{JoinHandle, JoinSet, spawn_blocking};

use crate::error::SessionError;
use crate::session::ContactChannel;

const DEFAULT_MAX_IN_FLIGHT_BULK: usize = 4;
const DEFAULT_BULK_READ_IDLE_TIMEOUT: Duration = Duration::from_secs(10);

/// Maximum uncompressed bulk payload size in bytes (32 MiB).
pub(crate) const MAX_BULK_PAYLOAD_BYTES: usize = 32 * 1024 * 1024;

/// Fixed wire header length for framed bulk streams.
pub(crate) const BULK_HEADER_LEN: usize = 8;

const BULK_MAGIC: [u8; 2] = *b"LB";
const CODEC_RAW: u8 = 0;
const CODEC_LZ4: u8 = 1;
const MIN_COMPRESS_BYTES: usize = 256;
const PROBE_THRESHOLD_BYTES: usize = 8_192;
const PROBE_SAMPLE_BYTES: usize = 4_096;
const SPAWN_BLOCKING_THRESHOLD: usize = 64 * 1024;

/// Wraps `bytes` in a framed bulk payload, using LZ4 when it shrinks the data
/// and falling back to raw bytes for small or already-compressed payloads.
///
/// # Errors
///
/// Returns [`SessionError::FrameTooLarge`] when `bytes` exceeds 32 MiB.
pub fn encode_bulk_frame(bytes: &[u8]) -> Result<Vec<u8>, SessionError> {
    if bytes.len() > MAX_BULK_PAYLOAD_BYTES {
        return Err(SessionError::FrameTooLarge {
            len: bytes.len(),
            max: MAX_BULK_PAYLOAD_BYTES,
        });
    }
    let Ok(uncompressed_len) = u32::try_from(bytes.len()) else {
        return Err(SessionError::FrameTooLarge {
            len: bytes.len(),
            max: MAX_BULK_PAYLOAD_BYTES,
        });
    };

    let compressed = should_attempt_lz4(bytes).then(|| lz4_compress(bytes));
    let (codec, body): (u8, &[u8]) = match compressed.as_deref() {
        Some(packed) if packed.len() < bytes.len() => (CODEC_LZ4, packed),
        _ => (CODEC_RAW, bytes),
    };

    let mut out = Vec::with_capacity(BULK_HEADER_LEN.saturating_add(body.len()));
    out.extend_from_slice(&BULK_MAGIC);
    out.push(codec);
    out.push(0);
    out.extend_from_slice(&uncompressed_len.to_be_bytes());
    out.extend_from_slice(body);
    Ok(out)
}

/// Decodes a framed bulk payload produced by [`encode_bulk_frame`].
///
/// # Errors
///
/// Returns [`SessionError::FrameTooLarge`] if the declared size exceeds 32 MiB
/// or [`SessionError::Io`] if the header or compressed body is invalid.
pub fn decode_bulk_frame(frame: &[u8]) -> Result<Vec<u8>, SessionError> {
    decode_bulk_frame_owned(frame.to_vec())
}

pub(crate) fn decode_bulk_frame_owned(mut frame: Vec<u8>) -> Result<Vec<u8>, SessionError> {
    let (codec, uncompressed_len) = parse_bulk_header(&frame)?;
    match codec {
        CODEC_RAW => {
            if frame.len().saturating_sub(BULK_HEADER_LEN) != uncompressed_len {
                return Err(invalid_data("raw bulk frame length mismatch"));
            }
            let _ = frame.drain(..BULK_HEADER_LEN);
            Ok(frame)
        }
        CODEC_LZ4 => decode_lz4_body(&frame[BULK_HEADER_LEN..], uncompressed_len),
        _ => Err(invalid_data("unsupported bulk frame codec")),
    }
}

fn decode_lz4_body(body: &[u8], uncompressed_len: usize) -> Result<Vec<u8>, SessionError> {
    lz4_decompress(body, uncompressed_len).map_err(|err| {
        SessionError::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid lz4 bulk payload: {err}"),
        ))
    })
}

fn invalid_data(msg: &str) -> SessionError {
    SessionError::Io(io::Error::new(io::ErrorKind::InvalidData, msg))
}

pub(crate) async fn encode_bulk_frame_async(bytes: &[u8]) -> Result<Vec<u8>, SessionError> {
    if bytes.len() > MAX_BULK_PAYLOAD_BYTES {
        return Err(SessionError::FrameTooLarge {
            len: bytes.len(),
            max: MAX_BULK_PAYLOAD_BYTES,
        });
    }
    if bytes.len() < SPAWN_BLOCKING_THRESHOLD {
        return encode_bulk_frame(bytes);
    }
    let owned = bytes.to_vec();
    spawn_blocking(move || encode_bulk_frame(&owned))
        .await
        .map_err(|err| SessionError::Io(io::Error::other(err)))?
}

pub(crate) async fn decode_bulk_frame_async(frame: Vec<u8>) -> Result<Vec<u8>, SessionError> {
    if frame.len() < SPAWN_BLOCKING_THRESHOLD {
        return decode_bulk_frame_owned(frame);
    }
    spawn_blocking(move || decode_bulk_frame_owned(frame))
        .await
        .map_err(|err| SessionError::Io(io::Error::other(err)))?
}

fn parse_bulk_header(frame: &[u8]) -> Result<(u8, usize), SessionError> {
    if frame.len() < BULK_HEADER_LEN || frame[0..2] != BULK_MAGIC || frame[3] != 0 {
        return Err(SessionError::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid bulk frame header",
        )));
    }
    let codec = frame[2];
    let raw_len = u32::from_be_bytes([frame[4], frame[5], frame[6], frame[7]]);
    let Ok(uncompressed_len) = usize::try_from(raw_len) else {
        return Err(SessionError::FrameTooLarge {
            len: usize::MAX,
            max: MAX_BULK_PAYLOAD_BYTES,
        });
    };
    if uncompressed_len > MAX_BULK_PAYLOAD_BYTES {
        return Err(SessionError::FrameTooLarge {
            len: uncompressed_len,
            max: MAX_BULK_PAYLOAD_BYTES,
        });
    }
    Ok((codec, uncompressed_len))
}

fn should_attempt_lz4(bytes: &[u8]) -> bool {
    if bytes.len() < MIN_COMPRESS_BYTES {
        return false;
    }
    if bytes.len() <= PROBE_THRESHOLD_BYTES {
        return true;
    }
    let sample = &bytes[..PROBE_SAMPLE_BYTES];
    let probe = lz4_compress(sample);
    probe.len().saturating_mul(10) < PROBE_SAMPLE_BYTES.saturating_mul(9)
}

/// Inbox that reads peer bulk streams in the background.
///
/// Each stream runs in its own bounded task with a per-chunk idle timeout.
/// Calling [`Self::recv`] inside `tokio::select!` never cuts off an active
/// read.
pub struct BulkInbox {
    rx: mpsc::Receiver<Vec<u8>>,
    dropped: Arc<AtomicUsize>,
    accept_task: JoinHandle<()>,
}

impl Drop for BulkInbox {
    fn drop(&mut self) {
        self.accept_task.abort();
    }
}

impl Debug for BulkInbox {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        f.debug_struct("BulkInbox")
            .field("dropped", &self.dropped_count())
            .finish_non_exhaustive()
    }
}

impl BulkInbox {
    /// Spawns a bounded background receiver reading bulk payloads from
    /// `channel`.
    #[must_use]
    pub fn spawn(channel: ContactChannel, capacity: usize) -> Self {
        Self::spawn_with_idle_timeout(channel, capacity, DEFAULT_BULK_READ_IDLE_TIMEOUT)
    }

    /// Spawns a bounded background receiver with a custom per-chunk
    /// `idle_timeout`.
    #[must_use]
    pub fn spawn_with_idle_timeout(
        channel: ContactChannel,
        capacity: usize,
        idle_timeout: Duration,
    ) -> Self {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        let dropped = Arc::new(AtomicUsize::new(0));
        let accept_task = tokio::spawn(run_bulk_accept_loop(
            channel,
            tx,
            Arc::clone(&dropped),
            idle_timeout,
        ));
        Self {
            rx,
            dropped,
            accept_task,
        }
    }

    /// Receives the next bulk payload.
    ///
    /// Safe to poll inside `tokio::select!`.
    pub async fn recv(&mut self) -> Option<Vec<u8>> {
        self.rx.recv().await
    }

    /// Returns how many bulk streams failed, timed out, or dropped.
    #[must_use]
    pub fn dropped_count(&self) -> usize {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Stops accepting new bulk streams and closes the inbox.
    pub fn close(&mut self) {
        self.accept_task.abort();
        self.rx.close();
    }
}

async fn run_bulk_accept_loop(
    channel: ContactChannel,
    tx: mpsc::Sender<Vec<u8>>,
    dropped: Arc<AtomicUsize>,
    idle_timeout: Duration,
) {
    let limiter = Arc::new(Semaphore::new(DEFAULT_MAX_IN_FLIGHT_BULK));
    let mut readers = JoinSet::new();

    loop {
        while readers.try_join_next().is_some() {}

        let Ok(permit) = Arc::clone(&limiter).acquire_owned().await else {
            break;
        };

        let accepted = tokio::select! {
            () = tx.closed() => break,
            res = channel.accept_bulk() => res,
        };
        let Ok(bulk_rx) = accepted else {
            break;
        };

        let payload_tx = tx.clone();
        let dropped_counter = Arc::clone(&dropped);
        readers.spawn(async move {
            let result = bulk_rx.read_all_with_idle_timeout(idle_timeout).await;
            drop(permit);
            match result {
                Ok(bytes) => {
                    if payload_tx.send(bytes).await.is_err() {
                        dropped_counter.fetch_add(1, Ordering::Relaxed);
                    }
                }
                Err(_) => {
                    dropped_counter.fetch_add(1, Ordering::Relaxed);
                }
            }
        });
    }

    while readers.join_next().await.is_some() {}
}
