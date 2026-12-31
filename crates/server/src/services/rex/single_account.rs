//! One OS account's sessions on its own Rex server.

mod actions;
mod connection;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use futures_util::future::join_all;
use rex::api::terminal::ShellOptions;
use rex::api::{client as rex_client, session};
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
use super::pane_name::PaneName;
use super::rpc::{attach, timed};
use super::terminal::run_terminal;
use super::view::{TERMINAL, find_block, read_view, require_native_owner, tabs, terminals};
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
    /// The configured shell; each account's own when unset.
    pub shell: Option<String>,
}

impl SingleAccountService {
    // Production calls this only after accounts::configured validates the OS setup.
    // Unit fixtures inject an Account for MockServer but use the same RPC identity checks.
    pub fn load(
        account: Account,
        path: &Path,
        shell: Option<String>,
    ) -> Result<Self, StorageError> {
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
                shell,
            }),
        })
    }

    /// The terminal a new tab or pane starts with.
    fn new_terminal(&self) -> Layout {
        self.inner
            .shell
            .clone()
            .map_or_else(Layout::shell, |shell| {
                Layout::terminal(ShellOptions {
                    shell: Some(shell),
                    ..Default::default()
                })
            })
    }

    fn require_account(&self, owner: &str) -> Result<(), RexError> {
        if owner == self.inner.account.name {
            Ok(())
        } else {
            Err(RexError::NotFound)
        }
    }

    /// Lists only this user's assigned sessions, each with its tabs and what runs in them.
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
        let mut listed = Vec::with_capacity(sessions.len());
        for session in sessions {
            // One that can't be read is still listed: opening it says why.
            let view = read_view(&client, &session.session_id, &store).await.ok();
            let unnamed = store.is_default_label(&session.session_id, &session.label);
            listed.push((session, unnamed, view));
        }
        // Asking what runs in each pane needs no ownership lock, so it doesn't hold up others.
        drop(store);
        let views = listed.iter().filter_map(|(_, _, view)| view.as_ref());
        let names = pane_names(&client, views).await;
        let sessions: Vec<_> = listed
            .iter()
            .map(|(session, unnamed, view)| {
                json!({
                    "session_id": session.session_id,
                    "label": session.label,
                    "unnamed": unnamed,
                    "tabs": view.as_ref().map(|view| tabs(view, &names)),
                })
            })
            .collect();
        Ok(json!({ "sessions": sessions, "active_session_id": active }))
    }

    /// Creates and durably assigns a session before publishing it.
    ///
    /// # Errors
    /// Returns [`RexError`] if validation, storage, or a Rex request fails.
    pub async fn create(&self, owner: &str, label: Option<String>) -> Result<Value, RexError> {
        self.require_account(owner)?;
        validate_label(label.as_deref())?;
        let unnamed = label.as_deref().is_none_or(|label| label.trim().is_empty());
        let mut store = self.inner.ownership.lock().await;
        let client = self.client(owner, &mut store).await?;
        // No automatic mutation retries. Ambiguous failures leave an unassigned, hidden session.
        let created = timed(client.call(session::Create {
            label,
            initial_windows: vec![session::create::InitialWindow {
                window_label: None,
                layout: self.new_terminal(),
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
        let view = read_view(&client, &created.session_id, &store).await?;
        if unnamed && let Some(label) = view["label"].as_str() {
            store.set_default_label(&created.session_id, label)?;
        }
        Ok(view)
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

    /// Explicitly destroys an owned session, which [`Self::undo_close`] can bring back for about
    /// a minute.
    ///
    /// # Errors
    /// Returns [`RexError`] if ownership is absent, the session holds blocks of another host, or
    /// Rex cannot complete the operation.
    pub async fn destroy(&self, owner: &str, id: &str) -> Result<(), RexError> {
        self.require_account(owner)?;
        let mut store = self.inner.ownership.lock().await;
        store.require(owner, id)?;
        let client = self.client(owner, &mut store).await?;
        attach(&client, id).await?;
        // Refuses a session that also holds another account's blocks.
        read_view(&client, id, &store).await?;
        timed(client.call(session::Destroy {
            session_id: id.to_owned(),
            undoable: Some(true),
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

    /// Brings back the pane, tab or session closed last, and reads its session.
    ///
    /// # Errors
    /// Returns [`RexError::NotFound`] when Rex holds nothing to bring back, and [`RexError`] if
    /// storage or a Rex request fails.
    pub async fn undo_close(&self, owner: &str) -> Result<Value, RexError> {
        self.require_account(owner)?;
        let mut store = self.inner.ownership.lock().await;
        let client = self.client(owner, &mut store).await?;
        let id = timed(client.call(rex_client::UndoClose {}))
            .await?
            .session_id
            .ok_or(RexError::Connection)?;
        // Rex undoes only what this client closed, and it closes only what the account owns. A
        // destroyed session lost its record, so it gets it back.
        if store.require(owner, &id).is_err() {
            store.assign(owner, &id)?;
        }
        attach(&client, &id).await?;
        let view = read_view(&client, &id, &store).await?;
        store.select(owner, &id)?;
        Ok(view)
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
        if target["creator_name"].as_str() != Some(TERMINAL) {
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

/// What runs in each terminal of these sessions, by block ID.
async fn pane_names(
    client: &Client,
    views: impl Iterator<Item = &Value>,
) -> HashMap<String, PaneName> {
    let sessions = views.map(|view| async {
        let blocks: Vec<_> = terminals(view).collect();
        let Some(first) = blocks.first() else {
            return Vec::new();
        };
        // Rex answers for the blocks of an attached session only.
        if attach(client, &first.session_id).await.is_err() {
            return Vec::new();
        }
        join_all(blocks.into_iter().map(|block| async move {
            let name = PaneName::read(client, &block).await;
            (block.block_id, name)
        }))
        .await
    });
    join_all(sessions).await.into_iter().flatten().collect()
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::services::rex::action::{Direction, WorkspaceAction};
    use crate::services::rex::testing::{assign, fixture, fixture_with, shell_view};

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
            assert_eq!(
                service.destroy("alice", "session:alice").await,
                Err(RexError::Conflict)
            );
            assert!(
                service
                    .terminal("alice", "session:alice", "block:one")
                    .await
                    .is_err()
            );
        }
        let forbidden = [
            "block.close",
            "session.destroy",
            "session.own_block",
            "data.connect",
        ];
        assert!(
            mock.requests()
                .iter()
                .all(|request| !forbidden.contains(&request.method.as_str()))
        );
    }

    #[tokio::test]
    async fn new_terminals_run_the_configured_shell() {
        for (shell, options) in [
            (Some("/bin/zsh"), json!({"shell":"/bin/zsh"})),
            (None, Value::Null),
        ] {
            let (mock, service) = fixture_with("alice", shell.map(Into::into)).await;
            mock.reply("session.create", json!({"session_id":"session:one"}));
            mock.reply("session.view", shell_view("session:one", None));
            mock.reply("session.new_window", json!({"revision":2}));
            mock.reply("session.new_split", json!({"revision":3}));
            service.create("alice", None).await.expect("create");
            for action in [
                WorkspaceAction::NewWindow { label: None },
                WorkspaceAction::NewSplit {
                    block_id: "block:one".into(),
                    direction: Direction::Horizontal,
                },
            ] {
                service
                    .action("alice", "session:one", action)
                    .await
                    .expect("action");
            }
            let sent = |method: &str| {
                mock.requests()
                    .into_iter()
                    .find(|request| request.method == method)
                    .expect("request")
                    .payload
            };
            for layout in [
                &sent("session.create")["initial_windows"][0]["layout"],
                &sent("session.new_window")["layout"],
                &sent("session.new_split")["layout"],
            ] {
                assert_eq!(layout["block"]["options"], options, "{layout}");
            }
        }
    }

    #[tokio::test]
    async fn a_session_keeps_its_automatic_name_until_somebody_names_it() {
        let (mock, service) = fixture().await;
        let label = Arc::new(std::sync::Mutex::new("quiet-meadow".to_owned()));
        let current = Arc::clone(&label);
        mock.on("session.view", move |_| {
            let mut view = shell_view("session:one", None);
            view["label"] = json!(*current.lock().expect("label"));
            Ok(view)
        });
        let current = Arc::clone(&label);
        mock.on("session.list", move |_| {
            Ok(json!({"sessions":[{"session_id":"session:one","label":*current.lock().expect("label")}]}))
        });
        let current = Arc::clone(&label);
        mock.on("session.set_label", move |request| {
            let given = request["label"].as_str().unwrap_or_default();
            *current.lock().expect("label") = if given.is_empty() {
                "calm-river"
            } else {
                given
            }
            .to_owned();
            Ok(json!({"revision":2}))
        });
        mock.reply("session.create", json!({"session_id":"session:one"}));
        mock.reply(
            "com.superlogical.terminal.title",
            json!({"title":"notes.md","owner":{"pid":7,"name":"vim"}}),
        );
        mock.reply(
            "com.superlogical.terminal.process",
            json!({"home":"/home/alice","foreground":{"pid":7,"user_id":1,"name":"vim","cwd":"/home/alice/code"}}),
        );
        service.create("alice", None).await.expect("create");
        let listed = service.list("alice").await.expect("list");
        let session = &listed["sessions"][0];
        assert_eq!(session["unnamed"], true);
        assert_eq!(
            session["tabs"][0]["panes"][0],
            json!({"block_id":"block:one","label":null,"title":"notes.md","program":"vim","folder":"~/code"})
        );
        for (label, unnamed) in [("Work", false), ("", true)] {
            let action = WorkspaceAction::SetLabel {
                label: label.into(),
            };
            service
                .action("alice", "session:one", action)
                .await
                .expect("rename");
            let listed = service.list("alice").await.expect("list");
            assert_eq!(listed["sessions"][0]["unnamed"], unnamed, "{label:?}");
        }
    }

    #[tokio::test]
    async fn a_deleted_session_can_be_brought_back_and_is_owned_again() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        mock.reply("session.view", shell_view("session:alice", None));
        mock.reply("session.destroy", json!({}));
        mock.reply(
            "client.undo_close",
            json!({"session_id":"session:alice","window_id":"window:one"}),
        );
        service
            .destroy("alice", "session:alice")
            .await
            .expect("destroy");
        let destroyed = mock
            .requests()
            .into_iter()
            .find(|request| request.method == "session.destroy")
            .expect("destroy");
        assert_eq!(destroyed.payload["undoable"], true);
        assert_eq!(
            service.view("alice", "session:alice").await,
            Err(RexError::NotFound)
        );
        assert_eq!(service.undo_close("bob").await, Err(RexError::NotFound));
        let view = service.undo_close("alice").await.expect("undo");
        assert_eq!(view["session_id"], "session:alice");
        service
            .view("alice", "session:alice")
            .await
            .expect("owned again");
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
        mock.reply("session.view", shell_view("session:old", None));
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
