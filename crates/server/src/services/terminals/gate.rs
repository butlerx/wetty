//! [`Gate`]: lets the reader thread wait while flow control has paused it.

use std::sync::{Condvar, Mutex, PoisonError};

/// Open by default. The reader waits at a closed gate.
#[derive(Debug, Default)]
pub struct Gate {
    closed: Mutex<bool>,
    changed: Condvar,
}

impl Gate {
    pub fn close(&self) {
        *self.closed.lock().unwrap_or_else(PoisonError::into_inner) = true;
    }

    pub fn open(&self) {
        *self.closed.lock().unwrap_or_else(PoisonError::into_inner) = false;
        self.changed.notify_all();
    }

    /// Blocks the calling thread until the gate is open.
    pub fn wait_open(&self) {
        let closed = self.closed.lock().unwrap_or_else(PoisonError::into_inner);
        let _open = self
            .changed
            .wait_while(closed, |closed| *closed)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_waiter_passes_once_the_gate_opens() {
        let gate = Arc::new(Gate::default());
        gate.close();
        let waiter = std::thread::spawn({
            let gate = Arc::clone(&gate);
            move || gate.wait_open()
        });
        std::thread::sleep(Duration::from_millis(20));
        assert!(!waiter.is_finished());
        gate.open();
        waiter.join().expect("waiter finished");
    }
}
