//! Which panes browsers have open.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};

use super::error::RexError;

/// The panes browsers have open, by block ID. All of an account's browser tabs
/// share one Rex client, which may hold a single connection to each pane.
#[derive(Clone, Debug, Default)]
pub(super) struct OpenPanes(Arc<Mutex<BTreeSet<String>>>);

impl OpenPanes {
    /// Claims a pane until the returned guard is dropped.
    pub fn claim(&self, block_id: &str) -> Result<OpenPane, RexError> {
        let mut open = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        open.insert(block_id.to_owned())
            .then(|| OpenPane {
                panes: self.clone(),
                block_id: block_id.to_owned(),
            })
            .ok_or(RexError::PaneOpen)
    }
}

/// Keeps a pane claimed while a browser has it open.
#[derive(Debug)]
pub(super) struct OpenPane {
    panes: OpenPanes,
    block_id: String,
}

impl Drop for OpenPane {
    fn drop(&mut self) {
        let mut open = self.panes.0.lock().unwrap_or_else(PoisonError::into_inner);
        open.remove(&self.block_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pane_is_open_in_one_browser_tab_at_a_time() {
        let panes = OpenPanes::default();
        let first = panes.claim("block:one").expect("free");
        assert_eq!(
            panes.claim("block:one").expect_err("taken"),
            RexError::PaneOpen
        );
        assert!(panes.claim("block:two").is_ok());
        drop(first);
        assert!(panes.claim("block:one").is_ok());
    }
}
