//! A mock Rex server, and an account that uses it, for tests.

use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;

use rex::Endpoint;
use rex::api::events::{ServerEvent, SessionEvent};
use rex::api::{server, types};
use rex::testing::MockServer;
use serde_json::{Value, json};

use super::accounts::Account;
use super::single_account::SingleAccountService;

pub(super) async fn fixture() -> (MockServer, SingleAccountService) {
    fixture_for("alice").await
}

pub(super) async fn fixture_for(owner: &str) -> (MockServer, SingleAccountService) {
    fixture_with(owner, None).await
}

pub(super) async fn fixture_with(
    owner: &str,
    shell: Option<String>,
) -> (MockServer, SingleAccountService) {
    let mock = MockServer::start().await;
    let Endpoint::Unix(socket) = mock.endpoint() else {
        panic!("Unix mock");
    };
    std::fs::set_permissions(
        socket.parent().expect("mock directory"),
        Permissions::from_mode(0o700),
    )
    .expect("private mock directory");
    std::fs::set_permissions(&socket, Permissions::from_mode(0o600)).expect("socket mode");
    mock.reply(
        "server.whoami",
        serde_json::to_value(server::whoami::Output {
            account: Some(owner.into()),
            ..Default::default()
        })
        .expect("identity"),
    );
    let status = types::ServerStatus {
        host_id: Some("stable-host".into()),
        ..Default::default()
    };
    mock.reply(
        "server.status",
        serde_json::to_value(status).expect("status"),
    );
    mock.reply(
        "session.attach",
        json!({"client_id":"client:wetty","view":{"revision":1}}),
    );
    // Only the OS account configuration is injected; Whoami/host validation
    // and all ownership/connection logic remain the production implementation.
    let account = Account {
        name: owner.into(),
        uid: users::get_effective_uid(),
        socket,
    };
    let path = account
        .ownership_path(
            &account
                .socket
                .parent()
                .expect("parent")
                .join("private/owners.json"),
        )
        .expect("store path");
    let service = SingleAccountService::load(account, &path, shell).expect("service");
    (mock, service)
}

pub(super) fn shell_view(id: &str, native_owner: Option<&str>) -> Value {
    json!({"session_id":id,"revision":1,"future":{"preserved":true},"windows":[{"window_id":"window:one","layers":[{"kind":"tiled","blocks":[{"block_id":"block:one","creator_name":"com.superlogical.terminal","host_id":"stable-host","owner":native_owner}]}]}]})
}

pub(super) async fn assign(service: &SingleAccountService, owner: &str, id: &str) {
    service
        .inner
        .ownership
        .lock()
        .await
        .assign(owner, id)
        .expect("assignment");
}

pub(super) fn view_changed(session_id: &str) -> ServerEvent {
    ServerEvent::Session(rex::api::events::SessionEnvelope {
        session_id: session_id.into(),
        event: SessionEvent::SessionViewChanged(rex::api::events::SessionViewChanged {
            revision: 2,
        }),
    })
}

pub(super) fn requests(mock: &MockServer, method: &str) -> usize {
    mock.requests()
        .iter()
        .filter(|request| request.method == method)
        .count()
}
