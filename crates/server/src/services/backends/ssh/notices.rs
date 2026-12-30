//! Text from the SSH server, or about it, for the visitor to read.

use std::sync::{Arc, Mutex, PoisonError};

use super::super::Prompter;
use crate::models::SessionEnd;

/// The most text held between two prompts.
const MAX_NOTICES: usize = 16 * 1024;

/// Collects what arrives while signing in, to show before the next prompt.
#[derive(Clone, Default)]
pub(super) struct Notices(Arc<Mutex<String>>);

impl Notices {
    pub(super) fn add(&self, text: &str) {
        let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let room = MAX_NOTICES.saturating_sub(held.len());
        let text = printable(text);
        let end = (0..=room.min(text.len()))
            .rev()
            .find(|end| text.is_char_boundary(*end))
            .unwrap_or_default();
        held.push_str(&text[..end]);
        if !held.is_empty() && !held.ends_with('\n') {
            held.push_str("\r\n");
        }
    }

    pub(super) fn show<P: Prompter>(&self, prompter: &mut P) -> Result<(), SessionEnd> {
        let text = std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner));
        if text.is_empty() {
            return Ok(());
        }
        prompter.show(&text)
    }
}

/// A server's text without the control characters that could move the cursor or
/// rewrite what is on screen, such as our own prompts.
pub(super) fn printable(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .fold(String::with_capacity(text.len()), |mut text, c| {
            if c == '\n' {
                text.push('\r');
            }
            text.push(c);
            text
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_sequences_are_defused_and_lines_end_for_a_terminal() {
        assert_eq!(
            printable("a\x1b[2Jb\r\nc\td\u{9b}e\n"),
            "a[2Jb\r\nc\tde\r\n"
        );
    }

    #[test]
    fn notices_are_bounded_and_end_with_a_new_line() {
        let notices = Notices::default();
        notices.add("no newline");
        assert_eq!(*notices.0.lock().expect("lock"), "no newline\r\n");
        for _ in 0..10 {
            notices.add(&"é".repeat(4096));
        }
        assert!(notices.0.lock().expect("lock").len() <= MAX_NOTICES + 2);
    }
}
