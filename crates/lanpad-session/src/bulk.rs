use std::fmt::{Debug, Formatter, Result as FmtResult};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::sync::{Semaphore, mpsc};
use tokio::task::{JoinHandle, JoinSet};

use crate::session::ContactChannel;

const DEFAULT_MAX_IN_FLIGHT_BULK: usize = 4;
const DEFAULT_BULK_READ_IDLE_TIMEOUT: Duration = Duration::from_secs(10);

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
