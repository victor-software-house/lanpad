//! Delayed clipboard sync across Mac and Windows.

mod engine;
#[cfg(target_os = "macos")]
mod macos;
mod protocol;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
mod windows_gdiplus;

use std::sync::{Arc, mpsc};
use std::thread;

pub use engine::{ClipboardEngine, ClipboardProbe, DEFAULT_FETCH_TIMEOUT};
use lanpad_session::driver::ClipboardTx;
pub use protocol::{
    ClipboardFormat, ClipboardFormatSet, ClipboardMessage, ClipboardOffer, ClipboardSensitivity,
    MAX_CLIPBOARD_BYTES, cf_dib_to_png, decode_message, encode_message, lf_to_crlf,
    normalize_to_lf, unwrap_windows_html_format, wrap_windows_html_format,
};

struct ReadJob {
    generation: u64,
    format: ClipboardFormat,
    tx: ClipboardTx,
}

/// Clipboard watcher with delayed rendering for Mac and Windows.
#[derive(Debug)]
pub struct ClipboardWatcher {
    engine: Arc<ClipboardEngine>,
    worker_tx: mpsc::SyncSender<ReadJob>,
}

impl Default for ClipboardWatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipboardWatcher {
    /// Creates a watcher synced to the current system clipboard counter.
    #[must_use]
    pub fn new() -> Self {
        let engine = ClipboardEngine::new(os_sequence_number());
        let (worker_tx, worker_rx) = mpsc::sync_channel::<ReadJob>(16);
        let _ = thread::Builder::new()
            .name("lanpad-clip-read".to_owned())
            .spawn(move || {
                while let Ok(job) = worker_rx.recv() {
                    let data = os_read_format(job.format);
                    ClipboardEngine::send_rendered_reply(job.generation, job.format, data, &job.tx);
                }
            });
        Self { engine, worker_tx }
    }

    /// Returns a handle to the [`ClipboardEngine`].
    #[must_use]
    pub fn engine(&self) -> Arc<ClipboardEngine> {
        Arc::clone(&self.engine)
    }

    /// Attaches the session's async send channel.
    pub fn attach_tx(&self, tx: ClipboardTx) {
        self.engine.attach_tx(tx);
    }

    /// Detaches the send channel and wakes waiting paste calls.
    pub fn detach_tx(&self) {
        self.engine.detach_tx();
    }

    /// Polls clipboard formats and returns an encoded
    /// [`ClipboardMessage::Offer`] when local content changed.
    pub fn poll_encoded(&mut self) -> Option<Vec<u8>> {
        self.engine
            .poll_offer_with(os_sequence_number(), os_probe_clipboard)
    }

    /// Handles an inbound frame for an offer, request, reply, or miss.
    pub fn apply_encoded(&mut self, raw: &[u8]) {
        let engine = Arc::clone(&self.engine);
        let worker_tx = self.worker_tx.clone();
        self.engine.handle_inbound_with(
            raw,
            move |offer| os_promise_remote(offer, engine),
            move |generation, format, tx| {
                if worker_tx
                    .try_send(ReadJob {
                        generation,
                        format,
                        tx: tx.clone(),
                    })
                    .is_err()
                {
                    ClipboardEngine::send_rendered_reply(generation, format, None, &tx);
                }
            },
        );
    }
}

fn os_sequence_number() -> u64 {
    #[cfg(target_os = "macos")]
    {
        macos::sequence_number()
    }
    #[cfg(target_os = "windows")]
    {
        windows::sequence_number()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        0
    }
}

fn os_probe_clipboard() -> ClipboardProbe {
    #[cfg(target_os = "macos")]
    {
        macos::probe_clipboard()
    }
    #[cfg(target_os = "windows")]
    {
        windows::probe_clipboard()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        ClipboardProbe::Unsupported
    }
}

fn os_read_format(format: ClipboardFormat) -> Option<Vec<u8>> {
    #[cfg(target_os = "macos")]
    {
        macos::read_format(format)
    }
    #[cfg(target_os = "windows")]
    {
        windows::read_format(format)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = format;
        None
    }
}

fn os_promise_remote(offer: ClipboardOffer, engine: Arc<ClipboardEngine>) {
    #[cfg(target_os = "macos")]
    {
        macos::promise_remote(offer, engine);
    }
    #[cfg(target_os = "windows")]
    {
        windows::promise_remote(offer, engine);
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        engine.clear_promise_pending(offer.generation);
    }
}
