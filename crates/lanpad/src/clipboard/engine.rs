//! Delayed clipboard state machine.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{Debug, Formatter, Result as FmtResult};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use lanpad_session::driver::ClipboardTx;

use super::protocol::{
    ClipboardFormat, ClipboardFormatSet, ClipboardMessage, ClipboardOffer, ClipboardSensitivity,
    MAX_CLIPBOARD_BYTES, decode_message, encode_message,
};

/// Default timeout for fetching an on-demand clipboard format from the peer.
pub const DEFAULT_FETCH_TIMEOUT: Duration = Duration::from_secs(5);

const RESPONSE_HEADER_OVERHEAD: usize = 19;

/// Result of probing local clipboard formats without reading bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardProbe {
    /// Local clipboard has at least one supported format.
    Ready {
        /// Formats present on the local clipboard.
        formats: ClipboardFormatSet,
        /// Privacy classification.
        sensitivity: ClipboardSensitivity,
    },
    /// Clipboard opened cleanly, but has no supported format.
    Unsupported,
    /// Clipboard is busy; retry on the next poll.
    Busy,
}

#[derive(Debug)]
struct RemoteState {
    offer: ClipboardOffer,
    cache: BTreeMap<ClipboardFormat, Option<Vec<u8>>>,
    in_flight: BTreeSet<ClipboardFormat>,
}

#[derive(Debug)]
struct EngineState {
    last_seq: u64,
    local_generation: u64,
    local_formats: ClipboardFormatSet,
    promised_generation: Option<u64>,
    promise_pending: bool,
    expected_remote_seq: Option<u64>,
    remote: Option<RemoteState>,
    outbound: Option<ClipboardTx>,
}

/// Thread-safe state for delayed offers, requests, and replies.
pub struct ClipboardEngine {
    state: Mutex<EngineState>,
    ready: Condvar,
}

impl Debug for ClipboardEngine {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        let summary = self.state.lock().map_or((0, 0, false), |s| {
            (s.last_seq, s.local_generation, s.remote.is_some())
        });
        f.debug_struct("ClipboardEngine")
            .field("last_seq", &summary.0)
            .field("local_generation", &summary.1)
            .field("has_remote_offer", &summary.2)
            .finish()
    }
}

impl ClipboardEngine {
    /// Creates an engine synced to `initial_seq`.
    #[must_use]
    pub fn new(initial_seq: u64) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(EngineState {
                last_seq: initial_seq,
                local_generation: 0,
                local_formats: ClipboardFormatSet::EMPTY,
                promised_generation: None,
                promise_pending: false,
                expected_remote_seq: None,
                remote: None,
                outbound: None,
            }),
            ready: Condvar::new(),
        })
    }

    /// Attaches the session's async send channel.
    pub fn attach_tx(&self, tx: ClipboardTx) {
        if let Ok(mut guard) = self.state.lock() {
            guard.outbound = Some(tx);
        }
    }

    /// Detaches the send channel and wakes waiting paste calls.
    pub fn detach_tx(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.outbound = None;
            guard.promise_pending = false;
            if let Some(remote) = &mut guard.remote {
                remote.in_flight.clear();
            }
            self.ready.notify_all();
        }
    }

    /// Records the sequence number from promising `generation` to skip echo.
    pub fn record_promised_seq(&self, generation: u64, seq: u64) {
        if let Ok(mut guard) = self.state.lock()
            && guard.promised_generation == Some(generation)
        {
            guard.promise_pending = false;
            guard.expected_remote_seq = Some(seq);
            guard.last_seq = seq;
        }
    }

    /// Clears `promise_pending` if scheduling the OS promise failed.
    pub fn clear_promise_pending(&self, generation: u64) {
        if let Ok(mut guard) = self.state.lock()
            && guard.promised_generation == Some(generation)
        {
            guard.promise_pending = false;
        }
    }

    /// Marks the active remote offer as overwritten by a local application.
    pub fn on_remote_lost(&self, generation: u64) {
        if let Ok(mut guard) = self.state.lock()
            && guard
                .remote
                .as_ref()
                .is_some_and(|r| r.offer.generation == generation)
        {
            guard.remote = None;
            if guard.promised_generation == Some(generation) {
                guard.promised_generation = None;
                guard.promise_pending = false;
            }
            self.ready.notify_all();
        }
    }

    /// Polls for a local change using `seq` and `probe`.
    /// Returns an encoded [`ClipboardMessage::Offer`] without reading bytes.
    pub fn poll_offer_with(
        &self,
        seq: u64,
        probe: impl FnOnce() -> ClipboardProbe,
    ) -> Option<Vec<u8>> {
        {
            let mut guard = self.state.lock().ok()?;
            if guard.promise_pending || seq == guard.last_seq {
                return None;
            }
            if guard.expected_remote_seq == Some(seq) {
                guard.last_seq = seq;
                return None;
            }
        }

        match probe() {
            ClipboardProbe::Busy => None,
            ClipboardProbe::Unsupported => {
                if let Ok(mut guard) = self.state.lock() {
                    guard.last_seq = seq;
                    guard.expected_remote_seq = None;
                    guard.local_formats = ClipboardFormatSet::EMPTY;
                }
                None
            }
            ClipboardProbe::Ready {
                formats,
                sensitivity,
            } => {
                if formats.is_empty() {
                    return None;
                }
                let mut guard = self.state.lock().ok()?;
                if guard.promise_pending || guard.expected_remote_seq == Some(seq) {
                    guard.last_seq = seq;
                    return None;
                }
                guard.last_seq = seq;
                guard.expected_remote_seq = None;
                guard.remote = None;
                guard.promised_generation = None;
                guard.local_generation = guard.local_generation.saturating_add(1);
                guard.local_formats = formats;
                let offer = ClipboardOffer {
                    generation: guard.local_generation,
                    formats,
                    sensitivity,
                };
                self.ready.notify_all();
                Some(encode_message(&ClipboardMessage::Offer(offer)))
            }
        }
    }

    /// Processes an inbound frame, calling `on_offer` for delayed promises and
    /// `on_request` for a peer's paste request.
    pub fn handle_inbound_with(
        &self,
        raw: &[u8],
        on_offer: impl FnOnce(ClipboardOffer),
        on_request: impl FnOnce(u64, ClipboardFormat, ClipboardTx),
    ) {
        let Some(msg) = decode_message(raw) else {
            return;
        };
        match msg {
            ClipboardMessage::Offer(offer) => {
                if let Ok(mut guard) = self.state.lock() {
                    guard.remote = Some(RemoteState {
                        offer,
                        cache: BTreeMap::new(),
                        in_flight: BTreeSet::new(),
                    });
                    guard.promised_generation = Some(offer.generation);
                    guard.promise_pending = true;
                    guard.local_formats = ClipboardFormatSet::EMPTY;
                    self.ready.notify_all();
                }
                on_offer(offer);
            }
            ClipboardMessage::Request { generation, format } => {
                let maybe_tx = self.state.lock().ok().and_then(|guard| {
                    let tx = guard.outbound.clone()?;
                    let valid = generation != 0
                        && generation == guard.local_generation
                        && guard.local_formats.contains(format);
                    Some((tx, valid))
                });
                let Some((tx, valid)) = maybe_tx else {
                    return;
                };
                if !valid {
                    let _ = tx.try_send(encode_message(&ClipboardMessage::NotFound {
                        generation,
                        format,
                    }));
                    return;
                }
                on_request(generation, format, tx);
            }
            ClipboardMessage::Response {
                generation,
                format,
                data,
            } => {
                if let Ok(mut guard) = self.state.lock()
                    && let Some(remote) = &mut guard.remote
                    && remote.offer.generation == generation
                {
                    remote.in_flight.remove(&format);
                    remote.cache.insert(format, Some(data));
                    self.ready.notify_all();
                }
            }
            ClipboardMessage::NotFound { generation, format } => {
                if let Ok(mut guard) = self.state.lock()
                    && let Some(remote) = &mut guard.remote
                    && remote.offer.generation == generation
                {
                    remote.in_flight.remove(&format);
                    remote.cache.insert(format, None);
                    self.ready.notify_all();
                }
            }
        }
    }

    /// Encodes and sends a rendered local clipboard format (or
    /// [`ClipboardMessage::NotFound`]) back to the requesting peer over `tx`.
    pub fn send_rendered_reply(
        generation: u64,
        format: ClipboardFormat,
        data: Option<Vec<u8>>,
        tx: &ClipboardTx,
    ) {
        let msg = match data {
            Some(bytes)
                if bytes.len().saturating_add(RESPONSE_HEADER_OVERHEAD) <= MAX_CLIPBOARD_BYTES =>
            {
                ClipboardMessage::Response {
                    generation,
                    format,
                    data: bytes,
                }
            }
            _ => ClipboardMessage::NotFound { generation, format },
        };
        let _ = tx.try_send(encode_message(&msg));
    }

    /// Fetches `format` for `generation`, serving cached hits right away and
    /// asking the peer on a miss up to `timeout`.
    #[must_use]
    pub fn fetch_remote_format(
        &self,
        generation: u64,
        format: ClipboardFormat,
        timeout: Duration,
    ) -> Option<Vec<u8>> {
        let deadline = Instant::now() + timeout;
        let mut guard = self.state.lock().ok()?;

        loop {
            let remote = guard.remote.as_mut()?;
            if remote.offer.generation != generation || !remote.offer.formats.contains(format) {
                return None;
            }
            if let Some(cached) = remote.cache.get(&format) {
                return cached.clone();
            }
            if !remote.in_flight.contains(&format) {
                let tx = guard.outbound.clone()?;
                if !tx.try_send(encode_message(&ClipboardMessage::Request {
                    generation,
                    format,
                })) {
                    return None;
                }
                if let Some(active) = guard.remote.as_mut() {
                    active.in_flight.insert(format);
                }
            } else if guard.outbound.is_none() {
                return None;
            }

            let now = Instant::now();
            if now >= deadline {
                if let Some(active) = guard.remote.as_mut()
                    && active.offer.generation == generation
                {
                    active.in_flight.remove(&format);
                }
                return None;
            }
            let remaining = deadline.saturating_duration_since(now);
            let Ok((next_guard, wait_res)) = self.ready.wait_timeout(guard, remaining) else {
                return None;
            };
            guard = next_guard;
            if wait_res.timed_out() {
                if let Some(active) = guard.remote.as_mut()
                    && active.offer.generation == generation
                {
                    if let Some(cached) = active.cache.get(&format) {
                        return cached.clone();
                    }
                    active.in_flight.remove(&format);
                }
                return None;
            }
        }
    }
}
