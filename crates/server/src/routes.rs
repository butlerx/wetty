//! The HTTP surface: the router, and serving it.

pub mod assets;
pub mod metrics;
pub mod pages;
pub mod problem;
pub mod terminals;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::middleware::from_fn_with_state;
use http::StatusCode;
use socketioxide::SocketIo;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::compression::CompressionLayer;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::timeout::TimeoutLayer;
use tower_telemetry::{HttpMetricsLayer, OtelTraceLayer, PropagatingSpanDecorator};

use crate::config::ServerConfig;
use crate::error::Error;
use crate::middleware::{self, ProbeFilter};
use crate::shutdown::Shutdown;
use crate::state::AppState;

/// Pages and assets take no body.
const BODY_LIMIT: usize = 16 * 1024;
/// Every page request finishes within this. Socket.IO is outside it.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Builds the app: pages, assets and metrics, with Socket.IO in front of them.
pub fn router(state: AppState, server: &ServerConfig) -> (Router, SocketIo) {
    let state = Arc::new(state);
    let (socket_layer, io) = terminals::layer(Arc::clone(&state), server);
    let app = Router::new()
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
        .layer(RequestBodyLimitLayer::new(BODY_LIMIT))
        // Socket.IO answers its own path before the page stack above, so long
        // polls and WebSockets aren't cut off by its timeout.
        .layer(socket_layer)
        // Before Socket.IO: a browser on another site never reaches a terminal.
        .layer(from_fn_with_state(
            Arc::clone(&state),
            middleware::origin_guard::check,
        ))
        // Outermost last: the span covers the metrics and every response.
        .layer(HttpMetricsLayer::default())
        .layer(OtelTraceLayer::<PropagatingSpanDecorator, ProbeFilter>::default())
        .with_state(state);
    (app, io)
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

/// Serves `app` until `shutdown`, then closes the Socket.IO connections and
/// waits up to `drain` for the rest.
///
/// # Errors
/// [`Error::Serve`] when the listener fails.
pub async fn serve(
    listener: Listener,
    app: Router,
    io: SocketIo,
    shutdown: Shutdown,
    drain: Duration,
) -> Result<(), Error> {
    tokio::spawn({
        let shutdown = shutdown.clone();
        async move {
            shutdown.wait().await;
            // WebSockets never finish on their own: end the sessions so the drain can.
            io.close().await;
        }
    });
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
                axum_server::from_tcp_rustls(listener, config)
                    .handle(handle)
                    .serve(app.into_make_service_with_connect_info::<SocketAddr>())
                    .await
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
