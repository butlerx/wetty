//! The HTTP surface: the router, and serving it.

pub mod assets;
pub mod auth;
pub mod metrics;
pub mod pages;
pub mod problem;
pub mod terminals;
pub mod workspace;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::middleware::from_fn_with_state;
use http::StatusCode;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::compression::CompressionLayer;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::timeout::TimeoutLayer;
use tower_telemetry::{HttpMetricsLayer, OtelTraceLayer, PropagatingSpanDecorator};

use crate::config::ServerConfig;
use crate::error::Error;
use crate::middleware::{self, ProbeFilter};
use crate::services::auth::PAM_TIMEOUT;
use crate::shutdown::Shutdown;
use crate::state::AppState;

/// Pages and assets take no body.
const BODY_LIMIT: usize = 16 * 1024;
/// Every page request finishes within this. Terminals are outside it.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

// A slow PAM check must fail as itself, before the request does.
const _: () = assert!(PAM_TIMEOUT.as_secs() < REQUEST_TIMEOUT.as_secs());

/// Builds the app: pages, assets and metrics, beside the terminal routes.
pub fn router(state: AppState, server: &ServerConfig) -> Router {
    let state = Arc::new(state);
    let pages = Router::new()
        .merge(pages::routes(&server.base))
        .merge(assets::routes(&server.base, &server.build_dir))
        .merge(metrics::routes(&server.base))
        .fallback(middleware::trailing_slash::redirect)
        // Innermost: every page, asset and redirect gets the security headers.
        .layer(from_fn_with_state(
            Arc::clone(&state),
            middleware::security_headers::apply,
        ))
        .layer(CompressionLayer::new())
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            REQUEST_TIMEOUT,
        ))
        .layer(CatchPanicLayer::custom(problem::panicked))
        .layer(RequestBodyLimitLayer::new(BODY_LIMIT));
    Router::new()
        // Beside the page stack, not in it: its timeout would cut sessions
        // off, and its compression would hold back the event stream.
        .merge(
            Router::new()
                .merge(terminals::routes(&server.base))
                .merge(
                    workspace::routes(&server.base).layer(TimeoutLayer::with_status_code(
                        StatusCode::REQUEST_TIMEOUT,
                        REQUEST_TIMEOUT,
                    )),
                )
                .route_layer(from_fn_with_state(
                    Arc::clone(&state),
                    middleware::auth_guard::check,
                )),
        )
        .merge(
            auth::routes(&server.base).layer(TimeoutLayer::with_status_code(
                StatusCode::REQUEST_TIMEOUT,
                REQUEST_TIMEOUT,
            )),
        )
        .merge(pages)
        // A browser on another site never reaches a terminal.
        .layer(from_fn_with_state(
            Arc::clone(&state),
            middleware::origin_guard::check,
        ))
        // Outermost last: the span covers the metrics and every response.
        .layer(HttpMetricsLayer::default())
        .layer(OtelTraceLayer::<PropagatingSpanDecorator, ProbeFilter>::default())
        .with_state(state)
}

/// A bound listener, ready to serve.
pub enum Listener {
    Tcp(tokio::net::TcpListener),
    Tls(std::net::TcpListener, axum_server::tls_rustls::RustlsConfig),
    #[cfg(unix)]
    Unix(tokio::net::UnixListener),
}

impl Listener {
    /// The TCP address, when listening on one.
    #[must_use]
    pub fn local_addr(&self) -> Option<SocketAddr> {
        match self {
            Self::Tcp(listener) => listener.local_addr().ok(),
            Self::Tls(listener, _) => listener.local_addr().ok(),
            #[cfg(unix)]
            Self::Unix(_) => None,
        }
    }
}

/// Serves `app` until `shutdown`, then waits up to `drain` for open
/// connections. Terminals close themselves on the same signal.
///
/// # Errors
/// [`Error::Serve`] when the listener fails.
pub async fn serve(
    listener: Listener,
    app: Router,
    shutdown: Shutdown,
    drain: Duration,
) -> Result<(), Error> {
    let serving = async {
        match listener {
            Listener::Tcp(listener) => {
                axum::serve(
                    listener,
                    app.into_make_service_with_connect_info::<SocketAddr>(),
                )
                .with_graceful_shutdown(shutdown.clone().wait())
                .await
            }
            Listener::Tls(listener, config) => {
                let handle = axum_server::Handle::new();
                tokio::spawn({
                    let (handle, shutdown) = (handle.clone(), shutdown.clone());
                    async move {
                        shutdown.wait().await;
                        handle.graceful_shutdown(Some(drain));
                    }
                });
                match axum_server::from_tcp_rustls(listener, config) {
                    Ok(server) => {
                        server
                            .handle(handle)
                            .serve(app.into_make_service_with_connect_info::<SocketAddr>())
                            .await
                    }
                    Err(error) => Err(error),
                }
            }
            #[cfg(unix)]
            Listener::Unix(listener) => {
                axum::serve(listener, app.into_make_service())
                    .with_graceful_shutdown(shutdown.clone().wait())
                    .await
            }
        }
    };
    let deadline = shutdown.clone().deadline(drain);
    tokio::select! {
        result = serving => result.map_err(Error::Serve),
        () = deadline => {
            tracing::warn!(?drain, "connections still open after the drain timeout; dropping them");
            Ok(())
        }
    }
}
