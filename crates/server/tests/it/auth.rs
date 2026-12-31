//! Authentication is enforced through the real router, not only the verifier.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};
use wetty_server::config::server::MissingOrigin;
use wetty_server::config::{AuthMode, Backend, Listen, OriginPolicy};
use wetty_server::error::Error;
use wetty_server::{Running, StartConfig};

use crate::{ORIGIN, command_config, server_config};

async fn start(mode: AuthMode, lifetime: u64) -> Running {
    let mut commands = command_config(None);
    commands.command = "/bin/cat".into();
    let mut config = StartConfig::new(server_config("/"), commands);
    config.backend = Backend::Pty;
    config.auth.mode = mode;
    config.auth.session_timeout = Duration::from_secs(lifetime);
    config.auth.allow_shared_command = true;
    if mode != AuthMode::Proxy {
        return wetty_server::start(config).await.expect("server starts");
    }
    let socket = socket_path();
    config.server.listen = Listen::Unix(socket.clone());
    let mut running = wetty_server::start(config).await.expect("server starts");
    running.local_addr = Some(proxy(socket).await);
    running
}

/// A socket beside the stand-in client, with a name short enough for every platform.
fn socket_path() -> PathBuf {
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).expect("random");
    crate::build_dir().join(format!("{:016x}.sock", u64::from_le_bytes(random)))
}

/// Stands in for a reverse proxy: a TCP address in front of `WeTTY`'s Unix socket.
async fn proxy(socket: PathBuf) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("proxy listens");
    let address = listener.local_addr().expect("proxy address");
    tokio::spawn(async move {
        while let Ok((mut browser, _)) = listener.accept().await {
            let socket = socket.clone();
            tokio::spawn(async move {
                if let Ok(mut server) = tokio::net::UnixStream::connect(&socket).await {
                    let _ = tokio::io::copy_bidirectional(&mut browser, &mut server).await;
                }
            });
        }
    });
    address
}

/// The message a server refuses to start with.
async fn refusal(config: StartConfig) -> String {
    match wetty_server::start(config).await {
        Err(Error::Config(error)) => error.to_string(),
        other => panic!("expected a refused configuration, got {other:?}"),
    }
}

#[tokio::test]
async fn a_loopback_tcp_proxy_is_refused_at_startup() {
    for address in ["127.0.0.1", "::1", "::ffff:127.0.0.1"] {
        let mut config = StartConfig::new(server_config("/"), command_config(None));
        config.backend = Backend::Pty;
        config.auth.mode = AuthMode::Proxy;
        config.auth.trusted_proxies = vec![address.parse().expect("address")];
        assert!(refusal(config).await.contains("loopback"), "{address}");
    }
}

#[tokio::test]
async fn a_custom_pty_command_needs_an_explicit_exception_once_users_sign_in() {
    let mut commands = command_config(None);
    commands.command = "/bin/bash".into();
    let mut config = StartConfig::new(server_config("/"), commands);
    config.backend = Backend::Pty;
    config.auth.mode = AuthMode::Proxy;
    config.server.listen = Listen::Unix(socket_path());
    assert!(refusal(config.clone()).await.contains("allowSharedCommand"));
    config.auth.allow_shared_command = true;
    let running = wetty_server::start(config).await.expect("server starts");
    running.trigger.fire();
}

fn base(running: &Running) -> String {
    format!("http://{}", running.local_addr.expect("TCP address"))
}

async fn login(running: &Running, user: &str) -> String {
    let response = reqwest::Client::new()
        .post(format!("{}/auth/login", base(running)))
        .header("origin", ORIGIN)
        .header("remote-user", user)
        .json(&json!({}))
        .send()
        .await
        .expect("login response");
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let result: Value = response.json().await.expect("login JSON");
    assert_eq!(result["username"], user);
    result["token"].as_str().expect("visit token").to_owned()
}

#[tokio::test]
async fn proxy_sign_in_is_mandatory_before_terminal_and_workspace_access() {
    let running = start(AuthMode::Proxy, 60).await;
    let client = reqwest::Client::new();
    for path in [
        "/backend",
        "/events",
        "/workspace",
        "/workspace/guessed-session",
    ] {
        let response = client
            .get(format!("{}{path}", base(&running)))
            .header("origin", ORIGIN)
            .header("remote-user", "alice")
            .send()
            .await
            .expect("response");
        assert_eq!(response.status(), 401, "{path}");
    }
    for path in ["/input", "/control", "/workspace/guessed-session"] {
        let response = client
            .post(format!("{}{path}", base(&running)))
            .header("origin", ORIGIN)
            .header("remote-user", "alice")
            .header("x-wetty-session", "guessed-stream")
            .json(&json!({"type":"close_block","block_id":"guessed-block"}))
            .send()
            .await
            .expect("response");
        assert_eq!(response.status(), 401, "{path}");
    }
    let mut request = format!("ws://{}/ws", running.local_addr.expect("address"))
        .into_client_request()
        .expect("WS request");
    request
        .headers_mut()
        .insert("origin", ORIGIN.parse().expect("origin"));
    request
        .headers_mut()
        .insert("remote-user", "alice".parse().expect("user"));
    let refused = tokio_tungstenite::connect_async(request).await;
    assert!(
        matches!(refused, Err(tokio_tungstenite::tungstenite::Error::Http(response)) if response.status() == 401)
    );
    let denied = client
        .post(format!("{}/auth/login", base(&running)))
        .header("origin", ORIGIN)
        .json(&json!({}))
        .send()
        .await
        .expect("denial");
    assert_eq!(denied.status(), 401);
    let cross_origin = client
        .post(format!("{}/auth/login", base(&running)))
        .header("origin", "https://evil.example")
        .json(&json!({}))
        .send()
        .await
        .expect("denial");
    assert_eq!(cross_origin.status(), 403);
    running.trigger.fire();
}

#[tokio::test]
async fn logout_interrupts_an_incomplete_authenticated_request_body() {
    let running = start(AuthMode::Proxy, 60).await;
    let token = login(&running, "alice").await;
    let address = running.local_addr.expect("address");
    let mut stream = tokio::net::TcpStream::connect(address).await.expect("TCP");
    let body = r#"{"label":"late"}"#;
    let headers = format!(
        "POST /workspace HTTP/1.1\r\nHost: {address}\r\nOrigin: {ORIGIN}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{{",
        body.len()
    );
    stream
        .write_all(headers.as_bytes())
        .await
        .expect("partial body");
    let response = reqwest::Client::new()
        .post(format!("{}/auth/logout", base(&running)))
        .header("origin", ORIGIN)
        .bearer_auth(&token)
        .send()
        .await
        .expect("logout");
    assert_eq!(response.status(), 204);
    let mut buffer = [0; 2048];
    let size = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buffer))
        .await
        .expect("lease cancels body extraction")
        .expect("response");
    assert!(String::from_utf8_lossy(&buffer[..size]).starts_with("HTTP/1.1 401"));
    let old = reqwest::Client::new()
        .get(format!("{}/backend", base(&running)))
        .header("origin", ORIGIN)
        .bearer_auth(&token)
        .send()
        .await
        .expect("response");
    assert_eq!(old.status(), 401);
    running.trigger.fire();
}

#[tokio::test]
async fn logout_closes_live_websocket_with_the_browser_authentication_code() {
    let running = start(AuthMode::Proxy, 60).await;
    let token = login(&running, "alice").await;
    let mut request = format!("ws://{}/ws", running.local_addr.expect("address"))
        .into_client_request()
        .expect("request");
    request
        .headers_mut()
        .insert("origin", ORIGIN.parse().expect("origin"));
    request.headers_mut().insert(
        "sec-websocket-protocol",
        format!("wetty, wetty-auth.{token}")
            .parse()
            .expect("protocols"),
    );
    let (mut socket, response) = tokio_tungstenite::connect_async(request)
        .await
        .expect("authenticated socket");
    assert_eq!(response.headers()["sec-websocket-protocol"], "wetty");
    let first = tokio::time::timeout(Duration::from_secs(2), socket.next())
        .await
        .expect("ready")
        .expect("frame")
        .expect("frame");
    assert!(matches!(first, Message::Text(text) if text.contains("login")));
    socket
        .send(Message::binary(b"live terminal\n".to_vec()))
        .await
        .expect("input");
    let logout = reqwest::Client::new()
        .post(format!("{}/auth/logout", base(&running)))
        .header("origin", ORIGIN)
        .bearer_auth(&token)
        .send()
        .await
        .expect("logout");
    assert_eq!(logout.status(), 204);
    let close = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(Ok(Message::Close(Some(close)))) = socket.next().await {
                break close;
            }
        }
    })
    .await
    .expect("revocation closes the transport");
    assert_eq!(u16::from(close.code), 4001);
    running.trigger.fire();
}

#[tokio::test]
async fn logout_ends_a_live_event_stream_with_an_expired_event() {
    let running = start(AuthMode::Proxy, 60).await;
    let token = login(&running, "alice").await;
    let client = reqwest::Client::new();
    let response = client
        .get(format!("{}/events", base(&running)))
        .header("origin", ORIGIN)
        .bearer_auth(&token)
        .send()
        .await
        .expect("stream");
    assert_eq!(response.status(), 200);
    let logout = client
        .post(format!("{}/auth/logout", base(&running)))
        .header("origin", ORIGIN)
        .bearer_auth(&token)
        .send()
        .await
        .expect("logout");
    assert_eq!(logout.status(), 204);
    let text = tokio::time::timeout(Duration::from_secs(2), response.text())
        .await
        .expect("revocation ends the stream")
        .expect("body");
    assert!(
        text.ends_with("event: expired\ndata: Authentication expired\n\n"),
        "{text}"
    );
    running.trigger.fire();
}

#[tokio::test]
async fn event_stream_posts_cannot_cross_authenticated_users() {
    let running = start(AuthMode::Proxy, 60).await;
    let alice = login(&running, "alice").await;
    let bob = login(&running, "bob").await;
    let client = reqwest::Client::new();
    let response = client
        .get(format!("{}/events", base(&running)))
        .header("origin", ORIGIN)
        .bearer_auth(&alice)
        .send()
        .await
        .expect("stream");
    assert_eq!(response.status(), 200);
    let mut stream = response.bytes_stream();
    let token = tokio::time::timeout(Duration::from_secs(2), async {
        let mut text = String::new();
        loop {
            let chunk = stream.next().await.expect("open stream").expect("chunk");
            text.push_str(&String::from_utf8_lossy(&chunk));
            if let Some(start) = text.find("event: session\n")
                && let Some(end) = text[start..].find("\n\n")
            {
                break text[start..start + end]
                    .lines()
                    .find_map(|line| line.strip_prefix("data: "))
                    .expect("session data")
                    .to_owned();
            }
        }
    })
    .await
    .expect("stream registration");
    let other = client
        .post(format!("{}/input", base(&running)))
        .header("origin", ORIGIN)
        .bearer_auth(&bob)
        .header("x-wetty-session", &token)
        .body("not yours\n")
        .send()
        .await
        .expect("post");
    assert_eq!(other.status(), 404);
    let own = client
        .post(format!("{}/input", base(&running)))
        .header("origin", ORIGIN)
        .bearer_auth(&alice)
        .header("x-wetty-session", &token)
        .body("own terminal\n")
        .send()
        .await
        .expect("post");
    assert_eq!(own.status(), 204);
    drop(stream);
    running.trigger.fire();
}

#[tokio::test]
async fn rex_needs_a_proxy_on_a_unix_socket() {
    let mut config = StartConfig::new(server_config("/"), command_config(None));
    config.backend = Backend::Rex;
    config.auth.trusted_proxies = vec!["192.0.2.1".parse().expect("address")];
    for mode in [AuthMode::Disabled, AuthMode::Proxy] {
        config.auth.mode = mode;
        assert!(
            refusal(config.clone()).await.contains("Unix socket"),
            "{mode:?} over TCP"
        );
    }
    // Over a socket sign-in is settled, so the missing account sockets are what's wrong.
    config.server.listen = Listen::Unix(socket_path());
    assert!(
        !refusal(config)
            .await
            .contains("Unix socket (server.socket)")
    );
}

#[tokio::test]
async fn by_default_the_terminal_opens_without_signing_in() {
    let mut commands = command_config(None);
    commands.command = "/bin/cat".into();
    let mut config = StartConfig::new(server_config("/"), commands);
    config.backend = Backend::Pty;
    let running = wetty_server::start(config).await.expect("server starts");
    let page = reqwest::get(base(&running)).await.expect("page");
    assert!(
        page.text()
            .await
            .expect("body")
            .contains(r#"data-auth="disabled""#)
    );
    let mut request = format!("ws://{}/ws", running.local_addr.expect("address"))
        .into_client_request()
        .expect("request");
    request
        .headers_mut()
        .insert("origin", ORIGIN.parse().expect("origin"));
    let (mut socket, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("no token needed");
    let first = tokio::time::timeout(Duration::from_secs(2), socket.next())
        .await
        .expect("ready")
        .expect("frame")
        .expect("frame");
    assert!(matches!(first, Message::Text(text) if text.contains("login")));
    running.trigger.fire();
}

#[tokio::test]
async fn shared_account_rex_is_refused_before_serving_untrusted_users() {
    let mock = rex::testing::MockServer::start().await;
    let rex::Endpoint::Unix(socket) = mock.endpoint() else {
        panic!("Unix mock");
    };
    let mut config = StartConfig::new(server_config("/"), command_config(None));
    config.backend = Backend::Rex;
    config.auth.mode = AuthMode::Proxy;
    config.server.listen = Listen::Unix(socket_path());
    config.rex.ownership_file = socket.parent().expect("parent").join("private/owners.json");
    assert!(
        matches!(
            wetty_server::start(config.clone()).await,
            Err(Error::Config(_))
        ),
        "Rex requires explicit per-user socket configuration"
    );
    #[cfg(unix)]
    {
        let service_user = users::get_user_by_uid(users::get_current_uid())
            .expect("service account")
            .name()
            .to_string_lossy()
            .into_owned();
        config.rex.user_sockets.insert(service_user, socket);
        assert!(
            matches!(wetty_server::start(config).await, Err(Error::Config(_))),
            "shell users must not run as the WeTTY service account"
        );
    }
    assert!(
        mock.requests().is_empty(),
        "unsafe topology must be rejected before any Rex calls"
    );
}

/// Tailscale Serve straight in front of the socket: it hides the browser's
/// `Host`, and names visitors by their Tailscale login.
#[tokio::test]
async fn tailscale_serve_signs_in_listed_users_without_another_proxy() {
    const SERVED: &str = "https://wetty.example.ts.net";
    let mut commands = command_config(None);
    commands.command = "/bin/cat".into();
    let mut config = StartConfig::new(server_config("/"), commands);
    let socket = socket_path();
    config.backend = Backend::Pty;
    config.server.listen = Listen::Unix(socket.clone());
    config.server.origins =
        OriginPolicy::new([SERVED], MissingOrigin::SameOriginOnly).expect("valid origin");
    config.auth.mode = AuthMode::Proxy;
    config.auth.allow_shared_command = true;
    config.auth.identity_header = "tailscale-user-login".parse().expect("header name");
    config.auth.users = Some([("alice@example.com".into(), "alice".into())].into());
    let running = wetty_server::start(config).await.expect("server starts");
    let base = format!("http://{}", proxy(socket).await);
    let client = reqwest::Client::new();
    let sign_in = |name: &'static str, value: &'static str| {
        client
            .post(format!("{base}/auth/login"))
            .header("host", "localhost")
            .header("x-forwarded-host", "wetty.example.ts.net")
            .header("origin", SERVED)
            .header(name, value)
            .json(&json!({}))
            .send()
    };
    for (name, value) in [
        ("tailscale-user-login", "eve@example.com"),
        ("remote-user", "alice"),
    ] {
        let refused = sign_in(name, value).await.expect("response");
        assert_eq!(refused.status(), 401, "{name}: {value}");
    }
    let login: Value = sign_in("tailscale-user-login", "alice@example.com")
        .await
        .expect("response")
        .json()
        .await
        .expect("login JSON");
    assert_eq!(login["username"], "alice");
    // Browsers leave Origin out of same-origin GETs, so only the host vouches for these.
    for (host, status) in [("wetty.example.ts.net", 200), ("evil.example", 403)] {
        let response = client
            .get(format!("{base}/backend"))
            .header("host", "localhost")
            .header("x-forwarded-host", host)
            .header("sec-fetch-site", "same-origin")
            .bearer_auth(login["token"].as_str().expect("visit token"))
            .send()
            .await
            .expect("response");
        assert_eq!(response.status(), status, "{host}");
    }
    running.trigger.fire();
}
