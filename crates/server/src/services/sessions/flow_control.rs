//! [`FlowControl`]: pausing a terminal the browser can't keep up with.
//!
//! Output is counted as it is sent; the browser acknowledges what it has
//! rendered with `commit`. Crossing the high watermark pauses the terminal;
//! falling back to the low watermark resumes it. The watermarks must be in
//! reach of the client's acknowledgement size, or a session can stall.

use crate::models::Commit;
use crate::models::protocol::MAX_FLOW_CONTROL_COMMIT;

/// Low/high watermark flow control, counted in UTF-16 code units: what the
/// browser's `string.length` counts.
#[derive(Debug, Clone, Copy)]
pub struct FlowControl {
    counter: u64,
    low: u64,
    high: u64,
}

/// A commit for more than was sent.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("commit of {committed} exceeds the {outstanding} characters outstanding")]
pub struct Overcommit {
    committed: u64,
    outstanding: u64,
}

impl Default for FlowControl {
    fn default() -> Self {
        // 2^19 and 2^21: twice and eight times the client's acknowledgement size.
        Self::new(524_288, MAX_FLOW_CONTROL_COMMIT)
    }
}

impl FlowControl {
    #[must_use]
    pub const fn new(low: u64, high: u64) -> Self {
        Self {
            counter: 0,
            low,
            high,
        }
    }

    /// Counts `text` as sent. `true` when the terminal should now pause.
    pub fn account(&mut self, text: &str) -> bool {
        let old = self.counter;
        self.counter += text.encode_utf16().count() as u64;
        old < self.high && self.counter >= self.high
    }

    /// Counts a commit. `Ok(true)` when the terminal should now resume.
    ///
    /// # Errors
    /// [`Overcommit`] when the browser acknowledges more than was sent.
    pub fn commit(&mut self, commit: Commit) -> Result<bool, Overcommit> {
        let committed = commit.get();
        let old = self.counter;
        self.counter = old.checked_sub(committed).ok_or(Overcommit {
            committed,
            outstanding: old,
        })?;
        Ok(old > self.low && self.counter <= self.low)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn commit(size: u64) -> Commit {
        Commit::parse(vec![json!(size)]).expect("valid commit")
    }

    #[test]
    fn crossing_the_high_watermark_pauses_once() {
        let mut flow = FlowControl::new(10, 20);
        assert!(!flow.account(&"a".repeat(19)));
        assert!(flow.account("a"));
        assert!(!flow.account("a"), "already paused");
    }

    #[test]
    fn falling_to_the_low_watermark_resumes_once() {
        let mut flow = FlowControl::new(10, 20);
        flow.account(&"a".repeat(25));
        assert_eq!(flow.commit(commit(10)), Ok(false));
        assert_eq!(flow.commit(commit(5)), Ok(true));
        assert_eq!(flow.commit(commit(5)), Ok(false), "already resumed");
    }

    #[test]
    fn characters_are_counted_as_the_browser_counts_them() {
        let mut flow = FlowControl::new(0, 4);
        // "é" is one UTF-16 unit, "😀" two: four in all, though nine UTF-8 bytes.
        assert!(flow.account("éé😀"));
    }

    #[test]
    fn committing_more_than_was_sent_is_refused_and_changes_nothing() {
        let mut flow = FlowControl::default();
        flow.account("abc");
        assert_eq!(
            flow.commit(commit(4)),
            Err(Overcommit {
                committed: 4,
                outstanding: 3
            })
        );
        assert_eq!(flow.commit(commit(3)), Ok(false));
    }
}
