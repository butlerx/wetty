//! [`OutputBuffer`]: fewer, larger WebSocket messages.
//!
//! Output is held back at most [`HOLD`], or sent at once past [`MAX_HELD`],
//! which keeps message counts down under heavy output.

use std::time::Duration;

use tokio::time::Instant;

const HOLD: Duration = Duration::from_millis(2);
const MAX_HELD: usize = 512 * 1024;

#[derive(Debug, Default)]
pub struct OutputBuffer {
    pending: String,
    deadline: Option<Instant>,
}

impl OutputBuffer {
    /// Holds `text`. `true` when the buffer is full and should be sent now.
    pub fn push(&mut self, text: String) -> bool {
        if self.pending.is_empty() {
            self.pending = text;
        } else {
            self.pending.push_str(&text);
        }
        self.deadline.get_or_insert_with(|| Instant::now() + HOLD);
        self.pending.len() > MAX_HELD
    }

    /// When the held output is due, if there is any.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    /// Takes everything held.
    pub fn take(&mut self) -> String {
        self.deadline = None;
        std::mem::take(&mut self.pending)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_output_is_held_until_its_deadline() {
        let mut buffer = OutputBuffer::default();
        assert!(buffer.deadline().is_none());
        assert!(!buffer.push("foo".into()));
        assert!(!buffer.push("bar".into()));
        assert!(buffer.deadline().is_some());
        assert_eq!(buffer.take(), "foobar");
        assert!(buffer.deadline().is_none());
    }

    #[test]
    fn output_past_the_limit_is_sent_at_once() {
        let mut buffer = OutputBuffer::default();
        assert!(buffer.push("x".repeat(MAX_HELD + 1)));
    }
}
