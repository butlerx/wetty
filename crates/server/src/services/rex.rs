//! Account-isolated Rex workspaces. Untrusted shell users never share the service UID.

mod accounts;
mod action;
mod error;
mod open_panes;
mod ownership;
mod pane;
mod pane_name;
mod rpc;
mod single_account;
mod terminal;
#[cfg(all(test, unix))]
mod testing;
mod view;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use serde_json::Value;

use self::single_account::SingleAccountService;
use crate::config::backend::RexConfig;
use crate::services::backends::{BackendError, Spawned};

pub use self::action::{Direction, WorkspaceAction, validate_label};
pub use self::error::{RexError, RexSetupError};
pub use self::ownership::StorageError;

/// Routes only authenticated, operator-mapped OS usernames to isolated accounts.
#[derive(Clone)]
pub struct RexService {
    accounts: Arc<BTreeMap<String, SingleAccountService>>,
}

impl fmt::Debug for RexService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RexService").finish_non_exhaustive()
    }
}

impl RexService {
    /// Validates all OS accounts/sockets and loads service-private per-account stores.
    /// No Rex requests at startup; a shared socket is never a fallback.
    ///
    /// # Errors
    /// Returns [`BackendError`] when any account, socket, or ownership directory is unsafe.
    pub async fn new(config: RexConfig) -> Result<Self, BackendError> {
        let accounts = tokio::task::spawn_blocking(move || {
            accounts::configured(&config.user_sockets)?
                .into_iter()
                .map(|account| {
                    let path =
                        account
                            .ownership_path(&config.ownership_file)
                            .map_err(|source| RexSetupError::InvalidOwnershipPath {
                                path: config.ownership_file.clone(),
                                source,
                            })?;
                    let name = account.name.clone();
                    match SingleAccountService::load(account, &path, config.shell.clone()) {
                        Ok(service) => Ok((name, service)),
                        Err(source) => Err(RexSetupError::OwnershipInitialization {
                            account: name,
                            source,
                        }),
                    }
                })
                .collect::<Result<BTreeMap<_, _>, _>>()
        })
        .await
        .map_err(|source| RexSetupError::InitializationJoin { source })??;
        Ok(Self {
            accounts: Arc::new(accounts),
        })
    }

    fn account(&self, owner: &str) -> Result<&SingleAccountService, RexError> {
        self.accounts.get(owner).ok_or(RexError::NotFound)
    }

    /// Lists only this mapped account's assigned sessions.
    ///
    /// # Errors
    /// Returns [`RexError`] for an unmapped owner or a failed account operation.
    pub async fn list(&self, owner: &str) -> Result<Value, RexError> {
        self.account(owner)?.list(owner).await
    }

    /// Creates a session in the authenticated user's own Rex server.
    ///
    /// # Errors
    /// Returns [`RexError`] for an unmapped owner or a failed account operation.
    pub async fn create(&self, owner: &str, label: Option<String>) -> Result<Value, RexError> {
        self.account(owner)?.create(owner, label).await
    }

    /// Reads an assigned workspace in this account only.
    ///
    /// # Errors
    /// Returns [`RexError`] for absent ownership or a failed account operation.
    pub async fn view(&self, owner: &str, id: &str) -> Result<Value, RexError> {
        self.account(owner)?.view(owner, id).await
    }

    /// Applies a closed-vocabulary action to this account's workspace.
    ///
    /// # Errors
    /// Returns [`RexError`] for absent ownership or a failed account operation.
    pub async fn action(
        &self,
        owner: &str,
        id: &str,
        action: WorkspaceAction,
    ) -> Result<Value, RexError> {
        self.account(owner)?.action(owner, id, action).await
    }

    /// Destroys an assigned workspace in this account only.
    ///
    /// # Errors
    /// Returns [`RexError`] for absent ownership or a failed account operation.
    pub async fn destroy(&self, owner: &str, id: &str) -> Result<(), RexError> {
        self.account(owner)?.destroy(owner, id).await
    }

    /// Brings back what this account closed last, if Rex still holds it.
    ///
    /// # Errors
    /// Returns [`RexError::NotFound`] when there is nothing left to bring back, and [`RexError`]
    /// for a failed account operation.
    pub async fn undo_close(&self, owner: &str) -> Result<Value, RexError> {
        self.account(owner)?.undo_close(owner).await
    }

    /// Opens only a terminal on the mapped account's verified local Rex host.
    ///
    /// # Errors
    /// Returns [`BackendError`] for absent ownership or a failed account operation.
    pub async fn terminal(
        &self,
        owner: &str,
        session_id: &str,
        block_id: &str,
    ) -> Result<Spawned, BackendError> {
        self.account(owner)?
            .terminal(owner, session_id, block_id)
            .await
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::path::Path;

    use rex::Endpoint;
    use rex::testing::MockServer;
    use serde_json::json;

    use super::testing::{assign, fixture, fixture_for, shell_view};
    use super::*;

    #[tokio::test]
    async fn public_constructor_has_no_shared_or_current_service_account_escape_hatch() {
        let mock = MockServer::start().await;
        let Endpoint::Unix(socket) = mock.endpoint() else {
            panic!("Unix mock");
        };
        let base = socket.parent().expect("parent").join("private/owners.json");
        let mut config = RexConfig {
            ownership_file: base,
            user_sockets: BTreeMap::new(),
            shell: None,
        };
        assert!(RexService::new(config.clone()).await.is_err());
        let current = users::get_user_by_uid(users::get_effective_uid()).expect("service account");
        config
            .user_sockets
            .insert(current.name().to_string_lossy().into_owned(), socket);
        assert!(RexService::new(config).await.is_err());
        assert!(mock.requests().is_empty());
        assert!(mock.hellos().is_empty());
    }

    #[tokio::test]
    async fn lists_hide_unassigned_sessions_and_clients_and_selection_are_user_isolated() {
        let (alice_mock, alice_child) = fixture().await;
        let (bob_mock, bob_child) = fixture_for("bob").await;
        assign(&alice_child, "alice", "session:alice").await;
        assign(&bob_child, "bob", "session:bob").await;
        let service = RexService {
            accounts: Arc::new(BTreeMap::from([
                ("alice".into(), alice_child.clone()),
                ("bob".into(), bob_child.clone()),
            ])),
        };
        alice_mock.reply("session.list", json!({"sessions":[{"session_id":"session:alice","label":"work"},{"session_id":"native","label":"alice"},{"session_id":"session:bob","label":"private"}]}));
        bob_mock.reply(
            "session.list",
            json!({"sessions":[{"session_id":"session:bob","label":"Bob"}]}),
        );
        let alice = service.list("alice").await.expect("list");
        let bob = service.list("bob").await.expect("list");
        assert_eq!(alice["sessions"].as_array().expect("sessions").len(), 1);
        assert_eq!(alice["active_session_id"], "session:alice");
        assert_eq!(bob["active_session_id"], "session:bob");
        service.list("alice").await.expect("cached client");
        assert_eq!(alice_mock.hellos().len(), 1);
        assert_eq!(bob_mock.hellos().len(), 1);
        assert_ne!(
            alice_child.inner.account.socket,
            bob_child.inner.account.socket
        );
        assert_ne!(
            alice_child
                .inner
                .account
                .ownership_path(Path::new("/private/owners.json"))
                .expect("alice store"),
            bob_child
                .inner
                .account
                .ownership_path(Path::new("/private/owners.json"))
                .expect("bob store")
        );
        for mock in [&alice_mock, &bob_mock] {
            assert!(
                mock.requests()
                    .iter()
                    .all(|request| request.method != "session.attach"
                        && request.method != "data.connect")
            );
        }
        let before = bob_mock.requests().len();
        assert_eq!(
            service.view("bob", "session:alice").await,
            Err(RexError::NotFound)
        );
        assert_eq!(service.list("unmapped").await, Err(RexError::NotFound));
        assert_eq!(bob_mock.requests().len(), before);
        assert_eq!(
            bob_child
                .inner
                .ownership
                .lock()
                .await
                .assignments
                .sessions
                .len(),
            1
        );
        assert_eq!(
            alice_child
                .inner
                .ownership
                .lock()
                .await
                .assignments
                .sessions
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn simultaneous_creation_assignments_survive_restart() {
        let (alice_mock, alice_child) = fixture().await;
        let (bob_mock, bob_child) = fixture_for("bob").await;
        for mock in [&alice_mock, &bob_mock] {
            // Equal native IDs from different servers are still separate workspaces.
            mock.reply("session.create", json!({"session_id":"session:one"}));
            mock.reply("session.view", shell_view("session:one", None));
        }
        let accounts = [
            alice_child.inner.account.clone(),
            bob_child.inner.account.clone(),
        ];
        let service = RexService {
            accounts: Arc::new(BTreeMap::from([
                ("alice".into(), alice_child),
                ("bob".into(), bob_child),
            ])),
        };
        let (alice, bob) = tokio::join!(
            service.create("alice", Some("same-label".into())),
            service.create("bob", Some("same-label".into()))
        );
        assert_eq!(alice.expect("alice")["session_id"], "session:one");
        assert_eq!(bob.expect("bob")["session_id"], "session:one");
        drop(service);
        for account in accounts {
            let base = account
                .socket
                .parent()
                .expect("parent")
                .join("private/owners.json");
            let path = account.ownership_path(&base).expect("path");
            let restored =
                SingleAccountService::load(account.clone(), &path, None).expect("restore");
            let store = restored.inner.ownership.lock().await;
            store
                .require(&account.name, "session:one")
                .expect("durable assignment");
            assert_eq!(store.assignments.active[&account.name], "session:one");
            assert_eq!(store.assignments.sessions.len(), 1);
            assert!(
                store
                    .require(
                        if account.name == "alice" {
                            "bob"
                        } else {
                            "alice"
                        },
                        "session:one"
                    )
                    .is_err()
            );
        }
    }
}
