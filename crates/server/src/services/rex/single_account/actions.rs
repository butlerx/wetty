//! Carrying out what a browser asked of a workspace.

use rex::api::{block, session, types};
use serde_json::Value;

use super::SingleAccountService;
use crate::services::rex::action::WorkspaceAction;
use crate::services::rex::error::RexError;
use crate::services::rex::rpc::{attach, timed};
use crate::services::rex::view::read_view;

impl SingleAccountService {
    /// Applies a validated action to an owned session.
    ///
    /// # Errors
    /// Returns [`RexError`] if ownership, resource validation, storage, or the Rex action fails.
    #[allow(
        clippy::too_many_lines,
        reason = "Keep the closed action vocabulary beside the single ownership/resource gate."
    )]
    pub async fn action(
        &self,
        owner: &str,
        id: &str,
        action: WorkspaceAction,
    ) -> Result<Value, RexError> {
        self.require_account(owner)?;
        let mut store = self.inner.ownership.lock().await;
        store.require(owner, id)?;
        action.validate()?;
        let client = self.client(owner, &mut store).await?;
        attach(&client, id).await?;
        let view = read_view(&client, id, &store).await?;
        action.require_resources(&view)?;
        let session_id = id.to_owned();
        // Rex gives a session without a name one of its own.
        let unnames =
            matches!(&action, WorkspaceAction::SetLabel { label } if label.trim().is_empty());
        match action {
            WorkspaceAction::NewWindow { label } => {
                timed(client.call(session::NewWindow {
                    session_id,
                    window_label: label,
                    layout: self.new_terminal(),
                    focus: Some(true),
                    idempotency_key: None,
                }))
                .await?;
            }
            WorkspaceAction::SetLabel { label } => {
                timed(client.call(session::SetLabel {
                    session_id,
                    label: Some(label),
                }))
                .await?;
            }
            WorkspaceAction::SetWindowLabel { window_id, label } => {
                timed(client.call(session::SetWindowLabel {
                    session_id,
                    window_id: Some(window_id),
                    label: Some(label),
                }))
                .await?;
            }
            WorkspaceAction::CloseWindow { window_id } => {
                timed(client.call(session::CloseWindow {
                    session_id,
                    window_id: Some(window_id),
                    undoable: Some(true),
                }))
                .await?;
            }
            WorkspaceAction::NewSplit {
                block_id,
                direction,
            } => {
                timed(client.call(session::NewSplit {
                    session_id,
                    anchor_id: Some(block_id),
                    window_id: None,
                    direction: direction.into(),
                    side: types::Side::After,
                    ratio: Some(0.5),
                    layout: self.new_terminal(),
                    focus: Some(true),
                    idempotency_key: None,
                }))
                .await?;
            }
            WorkspaceAction::CloseBlock { block_id } => {
                timed(client.call(block::Close {
                    session_id,
                    block_id: Some(block_id),
                    undoable: Some(true),
                    ..Default::default()
                }))
                .await?;
            }
            WorkspaceAction::FocusBlock { block_id } => {
                timed(client.call(session::FocusBlock {
                    session_id,
                    block_id: Some(block_id),
                }))
                .await?;
            }
            WorkspaceAction::ZoomBlock { block_id, zoom } => {
                timed(client.call(session::ZoomBlock {
                    session_id,
                    block_id: Some(block_id),
                    window_id: None,
                    zoom: Some(zoom),
                }))
                .await?;
            }
            WorkspaceAction::FocusWindow { window_id } => {
                timed(client.call(session::FocusWindow {
                    session_id,
                    window_id: Some(window_id),
                }))
                .await?;
            }
            WorkspaceAction::MoveWindow {
                window_id,
                before_window_id,
            } => {
                timed(client.call(session::MoveWindow {
                    session_id,
                    window_id: Some(window_id),
                    before_window_id,
                }))
                .await?;
            }
            WorkspaceAction::ResizePane {
                before_block_id,
                after_block_id,
                direction,
                ratio,
            } => {
                timed(client.call(session::ResizePane {
                    session_id,
                    before_block_id: Some(before_block_id),
                    after_block_id: Some(after_block_id),
                    direction: direction.into(),
                    ratio,
                }))
                .await?;
            }
        }
        let view = read_view(&client, id, &store).await?;
        if unnames && let Some(label) = view["label"].as_str() {
            store.set_default_label(id, label)?;
        }
        store.select(owner, id)?;
        Ok(view)
    }
}
