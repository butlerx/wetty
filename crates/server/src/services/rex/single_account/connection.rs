//! Connecting to the account's Rex server, and checking that it is the right one.

use rex::api::server;
use rex::{Client, Endpoint};

use super::SingleAccountService;
use crate::services::rex::error::RexError;
use crate::services::rex::ownership::Ownership;
use crate::services::rex::rpc::{ConnectError, connecting};

impl SingleAccountService {
    /// Only called after local ownership checks (or authenticated ID-less list/create).
    pub(in crate::services::rex) async fn client(
        &self,
        owner: &str,
        store: &mut Ownership,
    ) -> Result<Client, RexError> {
        self.require_account(owner)?;
        store.healthy()?;
        let mut cached = self.inner.client.lock().await;
        if let Some(client) = cached.as_ref().filter(|client| !client.is_closed()) {
            return Ok(client.clone());
        }
        self.inner.account.check_socket()?;
        // Reconnect returns a NEW Client; validate it before caching or any session RPC.
        let client = if let Some(old) = cached.as_ref() {
            connecting(owner, old.reconnect()).await?
        } else {
            connecting(
                owner,
                Client::builder()
                    .name("WeTTY")
                    .kind("app")
                    .endpoint(Endpoint::Unix(self.inner.account.socket.clone()))
                    .connect(),
            )
            .await?
        };
        let verified = async {
            self.inner.account.check_socket()?;
            let identity = connecting(owner, client.call(server::Whoami {})).await?;
            if identity.account.as_deref() != Some(owner) {
                return Err(ConnectError::OtherAccount(identity.account).report(owner));
            }
            let status = connecting(owner, client.call(server::Status {})).await?;
            store.bind(status.host_id.filter(|id| !id.is_empty()))?;
            Ok(())
        }
        .await;
        if let Err(error) = verified {
            client.close().await;
            return Err(error);
        }
        *cached = Some(client.clone());
        Ok(client)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::time::Duration;

    use rex::api::types;
    use serde_json::json;

    use super::*;
    use crate::services::rex::action::WorkspaceAction;
    use crate::services::rex::testing::{assign, fixture, shell_view};

    #[tokio::test]
    async fn whoami_mismatch_blocks_all_session_and_data_operations_without_caching() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        mock.reply(
            "server.whoami",
            serde_json::to_value(server::whoami::Output {
                account: Some("bob".into()),
                ..Default::default()
            })
            .expect("identity"),
        );
        assert_eq!(service.list("alice").await, Err(RexError::Connection));
        assert_eq!(
            service.create("alice", None).await,
            Err(RexError::Connection)
        );
        assert_eq!(
            service.view("alice", "session:alice").await,
            Err(RexError::Connection)
        );
        assert_eq!(
            service
                .action(
                    "alice",
                    "session:alice",
                    WorkspaceAction::NewWindow { label: None }
                )
                .await,
            Err(RexError::Connection)
        );
        assert_eq!(
            service.destroy("alice", "session:alice").await,
            Err(RexError::Connection)
        );
        assert!(
            service
                .terminal("alice", "session:alice", "block:one")
                .await
                .is_err()
        );
        assert!(service.inner.client.lock().await.is_none());
        assert!(
            mock.requests()
                .iter()
                .all(|request| request.method == "server.whoami")
        );
        assert!(
            service
                .inner
                .ownership
                .lock()
                .await
                .assignments
                .server_id
                .is_none()
        );
        mock.reply(
            "server.whoami",
            serde_json::to_value(server::whoami::Output::default()).expect("identity"),
        );
        assert_eq!(service.list("alice").await, Err(RexError::Connection));
    }

    #[tokio::test]
    async fn reconnect_rechecks_account_and_stable_host_before_any_session_rpc() {
        let (mock, service) = fixture().await;
        mock.reply("session.list", json!({"sessions":[]}));
        service.list("alice").await.expect("first connection");
        let old = service.inner.client.lock().await.clone().expect("client");
        mock.drop_controls();
        tokio::time::timeout(Duration::from_secs(2), old.closed())
            .await
            .expect("closed");
        mock.reply(
            "server.whoami",
            serde_json::to_value(server::whoami::Output {
                account: Some("bob".into()),
                ..Default::default()
            })
            .expect("identity"),
        );
        assert_eq!(service.list("alice").await, Err(RexError::Connection));
        mock.reply(
            "server.whoami",
            serde_json::to_value(server::whoami::Output {
                account: Some("alice".into()),
                ..Default::default()
            })
            .expect("identity"),
        );
        mock.reply(
            "server.status",
            serde_json::to_value(types::ServerStatus {
                host_id: Some("different-account-host".into()),
                ..Default::default()
            })
            .expect("status"),
        );
        assert_eq!(service.list("alice").await, Err(RexError::Storage));
        assert_eq!(
            mock.requests()
                .iter()
                .filter(|r| r.method == "session.list")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn reads_replace_closed_cached_clients_but_mutations_are_never_retried() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        mock.reply("session.list", json!({"sessions":[]}));
        service.list("alice").await.expect("first client");
        let old = service.inner.client.lock().await.clone().expect("client");
        mock.drop_controls();
        tokio::time::timeout(Duration::from_secs(2), old.closed())
            .await
            .expect("closed");
        service.list("alice").await.expect("replacement client");
        assert!(old.is_closed());
        assert!(
            !service
                .inner
                .client
                .lock()
                .await
                .as_ref()
                .expect("client")
                .is_closed()
        );
        mock.reply("session.view", shell_view("session:alice", None));
        mock.fail(
            "session.new_window",
            rex::ErrorCode::Timeout,
            503,
            "sensitive native metadata",
        );
        assert_eq!(
            service
                .action(
                    "alice",
                    "session:alice",
                    WorkspaceAction::NewWindow { label: None }
                )
                .await,
            Err(RexError::Connection)
        );
        assert_eq!(
            mock.requests()
                .iter()
                .filter(|r| r.method == "session.new_window")
                .count(),
            1
        );
    }
}
