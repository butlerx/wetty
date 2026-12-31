//! One open terminal pane: who may type into it, and requests to it.

use rex::api::events::{ServerEvent, SessionEvent};
use rex::api::terminal;
use rex::{BlockRef, Client, Event};

use super::error::RexError;
use super::open_panes::OpenPane;
use super::rpc::timed;
use super::view::{find_block, read_host_view, require_native_owner};
use crate::services::backends::RemoteInput;

/// What the last session view said about a pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    /// The session may have changed since; read its view again before relying on it.
    Stale,
    /// On this account's host, but controlled by another client.
    Viewer,
    /// On this account's host, and free for this client to type into.
    Owner,
}

/// One open terminal pane. `SingleAccountService::open_terminal` has already
/// checked that its session belongs to the signed-in user.
pub(super) struct Pane {
    pub client: Client,
    pub client_id: String,
    /// The account's own Rex host.
    pub host: String,
    pub block: BlockRef,
    pub access: Access,
    pub _open: OpenPane,
}

impl Pane {
    /// Reads the session's view again, only if it may have changed. Needs no
    /// ownership lock: a session leaves its user only by being destroyed, and
    /// then it has no view.
    async fn refresh(&mut self) -> Result<Access, RexError> {
        if self.access == Access::Stale {
            let view = read_host_view(&self.client, &self.block.session_id, &self.host).await?;
            let block = find_block(&view, &self.block.block_id)?;
            self.access = match require_native_owner(block, &self.client_id) {
                Ok(()) => Access::Owner,
                Err(_) => Access::Viewer,
            };
        }
        Ok(self.access)
    }

    /// Notes that `event` may have changed what [`Self::refresh`] checked.
    pub fn observe(&mut self, event: &Result<Event, rex::Error>) {
        let unrelated = matches!(
            event,
            Ok(Event { event: ServerEvent::Session(envelope), .. })
                if envelope.session_id != self.block.session_id
                    || matches!(envelope.event, SessionEvent::BlockEvent(_))
        );
        if !unrelated {
            self.access = Access::Stale;
        }
    }

    /// Whether `error` means the pane is gone, rather than one request refused.
    pub fn is_lost(&self, error: RexError) -> bool {
        error == RexError::NotFound || self.client.is_closed()
    }

    pub async fn input(&mut self, input: RemoteInput) -> Result<(), RexError> {
        if self.refresh().await? != Access::Owner {
            return Err(RexError::Conflict);
        }
        match input {
            RemoteInput::Bytes(bytes) => {
                // The RPC accepts text, not arbitrary bytes. Reject invalid UTF-8 explicitly,
                // never lossy-convert keystrokes or send them on the data websocket.
                let data = String::from_utf8(bytes).map_err(|_| RexError::Invalid)?;
                let expected = i64::try_from(data.len()).map_err(|_| RexError::Invalid)?;
                let written = timed(
                    self.client
                        .call_block(&self.block, terminal::Write { data }),
                )
                .await?;
                if written.bytes_written != expected {
                    return Err(RexError::Connection);
                }
            }
            RemoteInput::Resize(size) => {
                timed(self.client.call_block(
                    &self.block,
                    terminal::Resize {
                        // A hidden pane can measure as nothing; Rex needs at least one cell.
                        columns: u64::from(size.cols.max(1)),
                        rows: u64::from(size.rows.max(1)),
                        cell_width_px: None,
                        cell_height_px: None,
                    },
                ))
                .await?;
            }
        }
        Ok(())
    }

    pub async fn vt_snapshot(&mut self) -> Result<String, RexError> {
        self.refresh().await?;
        let snapshot = timed(self.client.call_block(
            &self.block,
            terminal::Format {
                format: Some("vt".into()),
                extra_charsets: Some(true),
                extra_cursor: Some(true),
                extra_modes: Some(true),
                extra_keyboard: Some(true),
                extra_palette: Some(true),
                extra_scrolling_region: Some(true),
                extra_style: Some(true),
                extra_tabstops: Some(true),
                ..Default::default()
            },
        ))
        .await?;
        if snapshot.id.is_some() || snapshot.content.len() > 1024 * 1024 {
            return Err(RexError::Invalid);
        }
        Ok(format!("\u{1b}c{}", snapshot.content))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::models::Dimensions;
    use crate::services::rex::open_panes::OpenPanes;
    use crate::services::rex::single_account::SingleAccountService;
    use crate::services::rex::testing::{assign, fixture, requests, shell_view, view_changed};

    async fn pane(service: &SingleAccountService) -> Pane {
        let mut store = service.inner.ownership.lock().await;
        Pane {
            client: service.client("alice", &mut store).await.expect("client"),
            client_id: "client:wetty".into(),
            host: store.server_id().expect("bound host").to_owned(),
            block: BlockRef::new("session:alice", "block:one"),
            access: Access::Stale,
            _open: OpenPanes::default().claim("block:one").expect("free"),
        }
    }

    #[tokio::test]
    async fn input_rejects_non_utf8_without_block_rpc_and_clamps_empty_resizes() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        mock.reply(
            "session.view",
            shell_view("session:alice", Some("client:wetty")),
        );
        mock.reply("com.superlogical.terminal.resize", json!({}));
        let mut pane = pane(&service).await;
        assert_eq!(
            pane.input(RemoteInput::Bytes(vec![0xff])).await,
            Err(RexError::Invalid)
        );
        assert!(
            mock.requests()
                .iter()
                .all(|r| !r.method.starts_with("com.superlogical.terminal."))
        );
        assert_eq!(
            pane.input(RemoteInput::Resize(Dimensions { cols: 0, rows: 24 }))
                .await,
            Ok(())
        );
        assert!(
            mock.requests()
                .iter()
                .any(|r| r.method == "com.superlogical.terminal.resize"
                    && r.payload["args"]["columns"] == 1
                    && r.payload["args"]["rows"] == 24)
        );
    }

    #[tokio::test]
    async fn typing_reads_the_view_again_only_after_the_session_changes() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        mock.reply(
            "session.view",
            shell_view("session:alice", Some("client:wetty")),
        );
        mock.reply(
            "com.superlogical.terminal.write",
            json!({"bytes_written":1}),
        );
        let mut pane = pane(&service).await;
        // Another pane's workspace change holds this for as long as it takes.
        let _busy = service.inner.ownership.lock().await;
        let mut events = pane.client.events();
        for _ in 0..3 {
            pane.input(RemoteInput::Bytes(b"x".to_vec()))
                .await
                .expect("typed");
        }
        assert_eq!(requests(&mock, "session.view"), 1);
        mock.emit(view_changed("session:other"));
        pane.observe(&events.recv().await);
        assert_eq!(pane.access, Access::Owner);
        mock.emit(view_changed("session:alice"));
        pane.observe(&events.recv().await);
        mock.reply(
            "session.view",
            shell_view("session:alice", Some("client:native")),
        );
        assert_eq!(
            pane.input(RemoteInput::Bytes(b"x".to_vec())).await,
            Err(RexError::Conflict)
        );
        assert_eq!(requests(&mock, "session.view"), 2);
        assert_eq!(requests(&mock, "com.superlogical.terminal.write"), 3);
    }
}
