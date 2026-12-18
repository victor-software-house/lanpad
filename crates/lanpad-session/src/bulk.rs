use std::fmt::{Debug, Formatter, Result as FmtResult};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Semaphore, mpsc};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;

use crate::session::ContactChannel;

const DEFAULT_MAX_IN_FLIGHT_BULK: usize = 4;
const BULK_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Inbox that reads peer bulk streams in the background.
///
/// Each stream runs in its own bounded task.
/// Calling [`Self::recv`] inside `tokio::select!` never cuts off an active
/// read.
pub struct BulkInbox {
    rx: mpsc::Receiver<Vec<u8>>,
    accept_task: JoinHandle<()>,
}

impl Drop for BulkInbox {
    fn drop(&mut self) {
        self.accept_task.abort();
    }
}

impl Debug for BulkInbox {
    fn fmt(&self, f: &mut Formatter<'_>) -> FmtResult {
        f.debug_struct("BulkInbox").finish_non_exhaustive()
    }
}

impl BulkInbox {
    /// Spawns a bounded background receiver reading bulk payloads from
    /// `channel`.
    #[must_use]
    pub fn spawn(channel: ContactChannel, capacity: usize) -> Self {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        let accept_task = tokio::spawn(run_bulk_accept_loop(channel, tx));
        Self { rx, accept_task }
    }

    /// Receives the next bulk payload.
    ///
    /// Safe to poll inside `tokio::select!`.
    pub async fn recv(&mut self) -> Option<Vec<u8>> {
        self.rx.recv().await
    }

    /// Stops accepting new bulk streams and closes the inbox.
    pub fn close(&mut self) {
        self.accept_task.abort();
        self.rx.close();
    }
}

async fn run_bulk_accept_loop(channel: ContactChannel, tx: mpsc::Sender<Vec<u8>>) {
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
        readers.spawn(async move {
            let result = timeout(BULK_READ_TIMEOUT, bulk_rx.read_all()).await;
            drop(permit);
            if let Ok(Ok(bytes)) = result {
                let _ = payload_tx.send(bytes).await;
            }
        });
    }

    while readers.join_next().await.is_some() {}
}
