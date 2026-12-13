//! [`Shutdown`]: the signal that stops the server.

use std::time::Duration;

use tokio::sync::watch;

/// Fires once. Clones all see it, so the listener and the Socket.IO
/// connections stop together.
#[derive(Debug, Clone)]
pub struct Shutdown(watch::Receiver<bool>);

/// Fires the [`Shutdown`] it was made with.
#[derive(Debug)]
pub struct Trigger(watch::Sender<bool>);

impl Shutdown {
    #[must_use]
    pub fn new() -> (Trigger, Self) {
        let (tx, rx) = watch::channel(false);
        (Trigger(tx), Self(rx))
    }

    /// Resolves once shutdown is triggered, or its trigger is dropped.
    pub async fn wait(mut self) {
        let _ = self.0.wait_for(|stopping| *stopping).await;
    }

    /// Resolves `timeout` after shutdown is triggered: the end of the drain.
    pub async fn deadline(self, timeout: Duration) {
        self.wait().await;
        tokio::time::sleep(timeout).await;
    }
}

impl Trigger {
    pub fn fire(&self) {
        let _ = self.0.send(true);
    }
}
