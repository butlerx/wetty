//! The page, asset, metrics and fallback routes, through the real router.

use axum::body::Body;
use http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use tower::ServiceExt;
use wetty_server::config::{AuthConfig, AuthMode, ClientFiles, EmbeddedFile, ServerConfig};
use wetty_server::middleware::{OriginGuard, SecurityHeaders};
use wetty_server::routes::terminals::Terminals;
use wetty_server::routes::{self, pages::Page};
use wetty_server::services::auth::AuthService;
use wetty_server::services::sessions::SessionService;
use wetty_server::shutdown::Shutdown;
use wetty_server::state::AppState;

use crate::{command_config, server_config};

fn app(base: &str) -> axum::Router {
    app_with(&server_config(base))
}

fn app_with(server: &ServerConfig) -> axum::Router {
    let state = AppState::builder()
        .sessions(SessionService::new(command_config(None), false))
        .page(Page::new(
            &server.base,
            &server.title,
            server.transport,
            server.assets,
            AuthMode::Disabled,
        ))
        .origin_guard(OriginGuard::new(
            server.origins.clone(),
            &server.base,
            false,
        ))
        .security_headers(SecurityHeaders::new(&server.framing, false))
        .metrics(wetty_server::metrics::install().expect("metrics recorder"))
        .terminals(Terminals::new(
            server.ping_interval,
            server.ping_timeout,
            Shutdown::new().1,
        ))
        .auth(AuthService::new(AuthConfig::default()))
        .build();
    routes::router(state, server)
}

async fn get(app: axum::Router, path: &str) -> http::Response<Body> {
    let request = Request::get(path)
        .header(header::HOST, "localhost:3000")
        .body(Body::empty())
        .expect("request");
    app.oneshot(request).await.expect("infallible")
}

async fn text(response: http::Response<Body>) -> String {
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    String::from_utf8(bytes.to_vec()).expect("utf-8 body")
}

#[tokio::test]
async fn the_page_is_served_at_the_base_and_ssh_paths() {
    for path in ["/wetty", "/wetty/ssh/alice"] {
        let response = get(app("/wetty"), path).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert!(
            response.headers()[header::CONTENT_TYPE]
                .to_str()
                .expect("ascii")
                .starts_with("text/html")
        );
        let body = text(response).await;
        assert!(body.contains("<title>WeTTY test</title>"));
        assert!(body.contains(r#"src="/wetty/client/wetty.js""#));
    }
}

#[tokio::test]
async fn pages_carry_the_security_headers() {
    let response = get(app("/"), "/").await;
    let headers = response.headers();
    assert_eq!(headers[header::X_FRAME_OPTIONS], "SAMEORIGIN");
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(
        headers[header::REFERRER_POLICY],
        "no-referrer-when-downgrade"
    );
    let csp = headers[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .expect("ascii");
    assert!(
        csp.contains("connect-src 'self' ws://localhost:3000"),
        "{csp}"
    );
}

/// A same-origin request as HTTP/2 delivers it: the host is in the URI, and
/// there is no `Host` header.
async fn get_http2(uri: &str) -> http::Response<Body> {
    let request = Request::get(uri)
        .version(http::Version::HTTP_2)
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .expect("request");
    app("/").oneshot(request).await.expect("infallible")
}

#[tokio::test]
async fn http2_requests_are_known_by_their_authority() {
    let page = get_http2("https://localhost:3000/").await;
    let csp = page.headers()[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .expect("ascii");
    assert!(csp.ends_with("ws://localhost:3000"), "{csp}");

    let allowed = get_http2("https://localhost:3000/events?page=%2F").await;
    assert_eq!(allowed.status(), StatusCode::OK);
    let refused = get_http2("https://evil.example.com/events?page=%2F").await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
}

/// Over plain HTTP, browsers send `Sec-Fetch-Site` only to localhost.
#[tokio::test]
async fn a_plain_http_event_stream_is_known_by_the_clients_header() {
    for (name, value, status) in [
        ("x-wetty-client", "1", StatusCode::OK),
        ("accept", "text/event-stream", StatusCode::FORBIDDEN),
        ("referer", "http://localhost:3000/", StatusCode::FORBIDDEN),
    ] {
        let request = Request::get("/events?page=%2F")
            .header(header::HOST, "localhost:3000")
            .header(name, value)
            .body(Body::empty())
            .expect("request");
        let response = app("/").oneshot(request).await.expect("infallible");
        assert_eq!(response.status(), status, "{name}");
    }
}

/// Another site's script may send the client's header only after a preflight.
#[tokio::test]
async fn a_preflight_for_the_clients_header_is_never_granted() {
    let request = Request::options("/events")
        .header(header::HOST, "localhost:3000")
        .header(header::ORIGIN, "http://evil.example.com")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
        .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "x-wetty-client")
        .body(Body::empty())
        .expect("request");
    let response = app("/").oneshot(request).await.expect("infallible");
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(
        !response
            .headers()
            .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN)
    );
}

#[tokio::test]
async fn client_assets_and_the_service_worker_are_served() {
    let response = get(app("/wetty"), "/wetty/client/wetty.js").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(text(response).await.contains("console.log"));
    let response = get(app("/wetty"), "/wetty/sw.js").await;
    assert_eq!(response.status(), StatusCode::OK);
}

/// The page stack over an embedded client holding one script and `sw.js`.
fn embedded_app() -> axum::Router {
    app_with(&ServerConfig {
        client: ClientFiles::Embedded(|path| {
            matches!(path, "client/wetty.js" | "sw.js").then(|| EmbeddedFile {
                body: b"console.log('embedded');".as_slice().into(),
                content_type: "text/javascript".into(),
                sha256: [0xab; 32],
            })
        }),
        ..server_config("/wetty")
    })
}

#[tokio::test]
async fn an_embedded_client_is_served_like_a_directory() {
    for path in ["/wetty/client/wetty.js", "/wetty/sw.js"] {
        let response = get(embedded_app(), path).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(response.headers()[header::CONTENT_TYPE], "text/javascript");
        assert_eq!(
            response.headers()[header::X_CONTENT_TYPE_OPTIONS],
            "nosniff"
        );
        assert!(text(response).await.contains("embedded"));
    }
    for path in ["/wetty/client/missing.js", "/wetty/client/../sw.js"] {
        let response = get(embedded_app(), path).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
}

#[tokio::test]
async fn an_unchanged_embedded_file_is_not_sent_again() {
    let first = get(embedded_app(), "/wetty/sw.js").await;
    let tag = first.headers()[header::ETAG].to_str().expect("ascii");
    let strong = tag.strip_prefix("W/").expect("a weak tag");
    for (known, status) in [
        (tag, StatusCode::NOT_MODIFIED),
        (strong, StatusCode::NOT_MODIFIED),
        ("*", StatusCode::NOT_MODIFIED),
        (&format!("\"old\", {tag}"), StatusCode::NOT_MODIFIED),
        ("W/\"old\"", StatusCode::OK),
        ("", StatusCode::OK),
    ] {
        let request = Request::get("/wetty/sw.js")
            .header(header::HOST, "localhost:3000")
            .header(header::IF_NONE_MATCH, known)
            .body(Body::empty())
            .expect("request");
        let response = embedded_app().oneshot(request).await.expect("infallible");
        assert_eq!(response.status(), status, "{known}");
    }
}

#[tokio::test]
async fn a_trailing_slash_redirects_to_the_path_without_it() {
    let response = get(app("/wetty"), "/wetty/?x=1").await;
    assert_eq!(response.status(), StatusCode::PERMANENT_REDIRECT);
    assert_eq!(response.headers()[header::LOCATION], "/wetty?x=1");
}

#[tokio::test]
async fn a_redirect_never_leaves_the_host() {
    for path in ["//evil.com/", "/\\evil.com/"] {
        let response = get(app("/"), path).await;
        assert_eq!(response.headers()[header::LOCATION], "/", "{path}");
    }
}

#[tokio::test]
async fn unknown_paths_get_the_problem_body() {
    let response = get(app("/"), "/nothing-here").await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = text(response).await;
    assert!(body.contains(r#""code":"not-found""#), "{body}");
}

#[tokio::test]
async fn metrics_record_requests_by_route_never_by_raw_path() {
    let app = app("/");
    get(app.clone(), "/ssh/some-secret-username").await;
    let response = get(app, "/metrics").await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = text(response).await;
    assert!(body.contains("http_server_requests_total"), "{body}");
    assert!(body.contains(r#"http_route="/ssh/{user}""#), "{body}");
    assert!(!body.contains("some-secret-username"));
}
