//! One OS account's sessions on its own Rex server.

mod actions;
mod connection;

use std::path::Path;
use std::sync::Arc;

use rex::api::session;
use rex::data::TerminalStream;
use rex::layout::Layout;
use rex::{BlockRef, Client};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use super::accounts::Account;
use super::action::{validate_id, validate_label};
use super::error::RexError;
use super::open_panes::OpenPanes;
use super::ownership::{Ownership, StorageError};
use super::pane::{Access, Pane};
use super::rpc::{attach, timed};
use super::terminal::run_terminal;
use super::view::{find_block, read_view, require_native_owner};
use crate::services::backends::{BackendError, RemoteIo, Spawned};

#[derive(Clone)]
pub(super) struct SingleAccountService {
    pub inner: Arc<Inner>,
}

pub(super) struct Inner {
    pub account: Account,
    // This mutex covers the complete read/check/RPC/update/fsync transaction.
    pub ownership: Mutex<Ownership>,
    pub client: Mutex<Option<Client>>,
    pub open_panes: OpenPanes,
}

impl SingleAccountService {
    // Production calls this only after accounts::configured validates the OS setup.
    // Unit fixtures inject an Account for MockServer but use the same RPC identity checks.
    pub fn load(account: Account, path: &Path) -> Result<Self, StorageError> {
        let ownership = Ownership::load(path, account.socket.clone())?;
        if ownership
            .assignments
            .sessions
            .values()
            .any(|owner| owner != &account.name)
        {
            return Err(StorageError::OtherAccount {
                path: path.to_owned(),
                account: account.name,
            });
        }
        Ok(Self {
            inner: Arc::new(Inner {
                account,
                ownership: Mutex::new(ownership),
                client: Mutex::new(None),
                open_panes: OpenPanes::default(),
            }),
        })
    }

    fn require_account(&self, owner: &str) -> Result<(), RexError> {
        if owner == self.inner.account.name {
            Ok(())
        } else {
            Err(RexError::NotFound)
        }
    }

    /// Lists only this user's assigned sessions.
    ///
    /// # Errors
    /// Returns [`RexError`] if private storage or the Rex connection cannot be used.
    pub async fn list(&self, owner: &str) -> Result<Value, RexError> {
        self.require_account(owner)?;
        let mut store = self.inner.ownership.lock().await;
        let client = self.client(owner, &mut store).await?;
        let listed = timed(client.call(session::List {})).await?;
        let sessions: Vec<_> = listed
            .sessions
            .into_iter()
            .filter(|session| store.require(owner, &session.session_id).is_ok())
            .collect();
        let active = store
            .assignments
            .active
            .get(owner)
            .filter(|id| sessions.iter().any(|session| session.session_id == **id))
            .cloned()
            .or_else(|| sessions.first().map(|session| session.session_id.clone()));
        if let Some(id) = &active {
            store.select(owner, id)?;
        }
        Ok(json!({ "sessions": sessions, "active_session_id": active }))
    }

    /// Creates and durably assigns a session before publishing it.
    ///
    /// # Errors
    /// Returns [`RexError`] if validation, storage, or a Rex request fails.
    pub async fn create(&self, owner: &str, label: Option<String>) -> Result<Value, RexError> {
        self.require_account(owner)?;
        validate_label(label.as_deref())?;
        let mut store = self.inner.ownership.lock().await;
        let client = self.client(owner, &mut store).await?;
        // No automatic mutation retries. Ambiguous failures leave an unassigned, hidden session.
        let created = timed(client.call(session::Create {
            label,
            initial_windows: vec![session::create::InitialWindow {
                window_label: None,
                layout: Layout::shell(),
            }],
            idempotency_key: None,
        }))
        .await?;
        // An unexpected reused ID is not a newly-created resource we may destroy.
        if store.assignments.sessions.contains_key(&created.session_id) {
            return Err(RexError::Connection);
        }
        if let Err(error) = store.assign(owner, &created.session_id) {
            // This freshly-created ID is authorized by the creation transaction itself.
            // Do not publish it unless private ownership is durably recorded.
            if attach(&client, &created.session_id).await.is_ok() {
                let _ = timed(client.call(session::Destroy {
                    session_id: created.session_id,
                    undoable: Some(false),
                }))
                .await;
            }
            return Err(error.into());
        }
        store.require(owner, &created.session_id)?;
        attach(&client, &created.session_id).await?;
        read_view(&client, &created.session_id, &store).await
    }

    /// Reads an owned session's authoritative layout.
    ///
    /// # Errors
    /// Returns [`RexError`] if ownership is absent, storage fails, or Rex cannot return the view.
    pub async fn view(&self, owner: &str, id: &str) -> Result<Value, RexError> {
        self.require_account(owner)?;
        let mut store = self.inner.ownership.lock().await;
        store.require(owner, id)?; // Before even connecting or attaching.
        let client = self.client(owner, &mut store).await?;
        attach(&client, id).await?;
        let view = read_view(&client, id, &store).await?;
        store.select(owner, id)?;
        Ok(view)
    }

    /// Explicitly destroys an owned session.
    ///
    /// # Errors
    /// Returns [`RexError`] if ownership is absent or Rex cannot complete the operation.
    pub async fn destroy(&self, owner: &str, id: &str) -> Result<(), RexError> {
        self.require_account(owner)?;
        let mut store = self.inner.ownership.lock().await;
        store.require(owner, id)?;
        let client = self.client(owner, &mut store).await?;
        attach(&client, id).await?;
        timed(client.call(session::Destroy {
            session_id: id.to_owned(),
            undoable: Some(false),
        }))
        .await?;
        // The session is gone, so this succeeded even if the record of who
        // owned it can't be removed. The storage failure itself is logged too.
        if store.remove(owner, id).is_err() {
            tracing::warn!(
                session = id,
                "destroyed a Rex session but couldn't remove its ownership record"
            );
        }
        Ok(())
    }

    /// Attaches to an owned terminal without stealing a native client's control.
    ///
    /// # Errors
    /// Returns [`BackendError`] if ownership, native control, or terminal stream setup fails.
    pub async fn terminal(
        &self,
        owner: &str,
        session_id: &str,
        block_id: &str,
    ) -> Result<Spawned, BackendError> {
        self.open_terminal(owner, session_id, block_id)
            .await
            .map_err(Into::into)
    }

    async fn open_terminal(
        &self,
        owner: &str,
        id: &str,
        block_id: &str,
    ) -> Result<Spawned, RexError> {
        self.require_account(owner)?;
        let mut store = self.inner.ownership.lock().await;
        store.require(owner, id)?;
        validate_id(block_id)?;
        let client = self.client(owner, &mut store).await?;
        // Before the first view, so no later change to it is missed.
        let events = client.events();
        let attached = attach(&client, id).await?;
        let view = read_view(&client, id, &store).await?;
        let target = find_block(&view, block_id)?;
        if target["creator_name"].as_str() != Some("com.superlogical.terminal") {
            return Err(RexError::Invalid);
        }
        require_native_owner(target, &attached.client_id)?;
        let open = self.inner.open_panes.claim(block_id)?;
        let claimed = timed(client.call(session::OwnBlock {
            session_id: id.to_owned(),
            block_ids: vec![Some(block_id.to_owned())],
            mode: Some("request".into()),
        }))
        .await?;
        if !claimed.blocks.iter().any(|block| {
            block.block_id.as_deref() == Some(block_id)
                && block.owner.as_deref() == Some(&attached.client_id)
        }) {
            return Err(RexError::Conflict);
        }
        // All local checks precede data.connect, which TerminalStream::open issues.
        store.require(owner, id)?;
        let block = BlockRef::new(id, block_id);
        let stream = timed(TerminalStream::open(&client, &block)).await?;
        let host = store.server_id()?.to_owned();
        let (spawned, io) = RemoteIo::new();
        let pane = Pane {
            client,
            client_id: attached.client_id,
            host,
            block,
            access: Access::Stale,
            _open: open,
        };
        tokio::spawn(run_terminal(pane, events, stream, io));
        Ok(spawned)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::services::rex::action::WorkspaceAction;
    use crate::services::rex::testing::{assign, fixture, shell_view};

    #[tokio::test]
    async fn remote_or_missing_block_hosts_cannot_receive_mutations_or_data_tickets() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        for host in [json!("another-account-host"), Value::Null] {
            let mut view = shell_view("session:alice", None);
            view["windows"][0]["layers"][0]["blocks"][0]["host_id"] = host;
            mock.reply("session.view", view);
            assert_eq!(
                service.view("alice", "session:alice").await,
                Err(RexError::Conflict)
            );
            assert_eq!(
                service
                    .action(
                        "alice",
                        "session:alice",
                        WorkspaceAction::CloseBlock {
                            block_id: "block:one".into()
                        }
                    )
                    .await,
                Err(RexError::Conflict)
            );
            assert!(
                service
                    .terminal("alice", "session:alice", "block:one")
                    .await
                    .is_err()
            );
        }
        assert!(mock.requests().iter().all(|request| {
            !["block.close", "session.own_block", "data.connect"].contains(&request.method.as_str())
        }));
    }

    #[tokio::test]
    async fn forged_owner_is_denied_before_any_rex_call_or_connection() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        assert_eq!(
            service.view("bob", "session:alice").await,
            Err(RexError::NotFound)
        );
        assert_eq!(
            service
                .action(
                    "bob",
                    "session:alice",
                    WorkspaceAction::SetLabel {
                        label: "stolen".into()
                    }
                )
                .await,
            Err(RexError::NotFound)
        );
        assert_eq!(
            service.destroy("bob", "session:alice").await,
            Err(RexError::NotFound)
        );
        assert!(
            service
                .terminal("bob", "session:alice", "block:one")
                .await
                .is_err()
        );
        assert_eq!(
            service.view("alice", "native-unassigned").await,
            Err(RexError::NotFound)
        );
        assert!(mock.requests().is_empty());
        assert!(mock.hellos().is_empty());
    }

    #[tokio::test]
    async fn owned_views_preserve_unknown_objects_and_forged_blocks_never_get_tickets_or_mutations()
    {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        let raw = shell_view("session:alice", None);
        mock.reply("session.view", raw.clone());
        assert_eq!(
            service.view("alice", "session:alice").await.expect("view"),
            raw
        );
        assert_eq!(
            service
                .action(
                    "alice",
                    "session:alice",
                    WorkspaceAction::CloseBlock {
                        block_id: "forged".into()
                    }
                )
                .await,
            Err(RexError::NotFound)
        );
        assert!(
            service
                .terminal("alice", "session:alice", "forged")
                .await
                .is_err()
        );
        mock.reply("session.view", shell_view("session:alice", Some("native")));
        assert!(
            service
                .terminal("alice", "session:alice", "block:one")
                .await
                .is_err()
        );
        assert!(mock.requests().iter().all(|request| {
            !["block.close", "session.own_block", "data.connect"].contains(&request.method.as_str())
        }));
    }

    #[tokio::test]
    async fn failed_ownership_save_destroys_only_the_unpublished_new_session() {
        let (mock, service) = fixture().await;
        let account = &service.inner.account;
        let path = account
            .ownership_path(
                &account
                    .socket
                    .parent()
                    .expect("parent")
                    .join("private/owners.json"),
            )
            .expect("store path");
        mock.on("session.create", move |_| {
            std::fs::remove_file(&path).expect("remove ownership");
            symlink("missing", &path).expect("unsafe ownership");
            Ok(json!({"session_id":"session:new"}))
        });
        mock.reply("session.destroy", json!({}));
        assert_eq!(service.create("alice", None).await, Err(RexError::Storage));
        let requests = mock.requests();
        let destroyed = requests
            .iter()
            .find(|request| request.method == "session.destroy")
            .expect("rollback");
        assert_eq!(destroyed.payload["session_id"], "session:new");
        assert_eq!(
            service.view("alice", "session:new").await,
            Err(RexError::Storage)
        );
        assert_eq!(mock.requests().len(), requests.len());
    }

    #[tokio::test]
    async fn destroying_a_session_succeeds_even_if_its_record_cannot_be_removed() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:old").await;
        let account = &service.inner.account;
        let folder = account.socket.parent().expect("parent");
        let path = account
            .ownership_path(&folder.join("private/owners.json"))
            .expect("store path");
        mock.on("session.destroy", move |_| {
            std::fs::remove_file(&path).expect("remove ownership");
            symlink("missing", &path).expect("unsafe ownership");
            Ok(json!({}))
        });
        assert_eq!(service.destroy("alice", "session:old").await, Ok(()));
        // The store no longer authorizes anything.
        assert_eq!(
            service.view("alice", "session:old").await,
            Err(RexError::Storage)
        );
    }
}
