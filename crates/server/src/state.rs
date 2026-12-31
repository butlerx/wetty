//! [`AppState`]: what the routes and middleware share.

use metrics_exporter_prometheus::PrometheusHandle;

use crate::middleware::{OriginGuard, SecurityHeaders};
use crate::routes::pages::Page;
use crate::routes::terminals::Terminals;
use crate::services::auth::AuthService;
use crate::services::sessions::SessionService;

#[derive(Debug, Clone)]
pub struct AppState {
    sessions: SessionService,
    page: Page,
    origin_guard: OriginGuard,
    security_headers: SecurityHeaders,
    metrics: PrometheusHandle,
    terminals: Terminals,
    auth: AuthService,
}

impl AppState {
    /// Starts a state with every part still [`Missing`].
    pub fn builder() -> AppStateBuilder {
        AppStateBuilder {
            sessions: Missing,
            page: Missing,
            origin_guard: Missing,
            security_headers: Missing,
            metrics: Missing,
            terminals: Missing,
            auth: Missing,
        }
    }

    #[must_use]
    pub fn auth(&self) -> &AuthService {
        &self.auth
    }

    #[must_use]
    pub fn sessions(&self) -> &SessionService {
        &self.sessions
    }

    #[must_use]
    pub fn page(&self) -> &Page {
        &self.page
    }

    #[must_use]
    pub fn origin_guard(&self) -> &OriginGuard {
        &self.origin_guard
    }

    #[must_use]
    pub fn security_headers(&self) -> &SecurityHeaders {
        &self.security_headers
    }

    #[must_use]
    pub fn metrics(&self) -> &PrometheusHandle {
        &self.metrics
    }

    #[must_use]
    pub fn terminals(&self) -> &Terminals {
        &self.terminals
    }
}

/// Marks a part of [`AppState`] that hasn't been given yet.
#[derive(Debug, Clone, Copy, Default)]
pub struct Missing;

/// Builds an [`AppState`]. Each type parameter is [`Missing`] until its part is
/// given, and only a builder with every part has a `build`, so leaving one out
/// (such as who may sign in) doesn't compile:
///
/// ```compile_fail,E0599
/// wetty_server::state::AppState::builder().build();
/// ```
#[derive(Debug)]
#[must_use]
pub struct AppStateBuilder<
    S = Missing,
    P = Missing,
    O = Missing,
    H = Missing,
    M = Missing,
    T = Missing,
    A = Missing,
> {
    sessions: S,
    page: P,
    origin_guard: O,
    security_headers: H,
    metrics: M,
    terminals: T,
    auth: A,
}

impl<S, P, O, H, M, T, A> AppStateBuilder<S, P, O, H, M, T, A> {
    pub fn sessions(
        self,
        sessions: SessionService,
    ) -> AppStateBuilder<SessionService, P, O, H, M, T, A> {
        AppStateBuilder {
            sessions,
            page: self.page,
            origin_guard: self.origin_guard,
            security_headers: self.security_headers,
            metrics: self.metrics,
            terminals: self.terminals,
            auth: self.auth,
        }
    }

    pub fn page(self, page: Page) -> AppStateBuilder<S, Page, O, H, M, T, A> {
        AppStateBuilder {
            sessions: self.sessions,
            page,
            origin_guard: self.origin_guard,
            security_headers: self.security_headers,
            metrics: self.metrics,
            terminals: self.terminals,
            auth: self.auth,
        }
    }

    pub fn origin_guard(
        self,
        origin_guard: OriginGuard,
    ) -> AppStateBuilder<S, P, OriginGuard, H, M, T, A> {
        AppStateBuilder {
            sessions: self.sessions,
            page: self.page,
            origin_guard,
            security_headers: self.security_headers,
            metrics: self.metrics,
            terminals: self.terminals,
            auth: self.auth,
        }
    }

    pub fn security_headers(
        self,
        security_headers: SecurityHeaders,
    ) -> AppStateBuilder<S, P, O, SecurityHeaders, M, T, A> {
        AppStateBuilder {
            sessions: self.sessions,
            page: self.page,
            origin_guard: self.origin_guard,
            security_headers,
            metrics: self.metrics,
            terminals: self.terminals,
            auth: self.auth,
        }
    }

    pub fn metrics(
        self,
        metrics: PrometheusHandle,
    ) -> AppStateBuilder<S, P, O, H, PrometheusHandle, T, A> {
        AppStateBuilder {
            sessions: self.sessions,
            page: self.page,
            origin_guard: self.origin_guard,
            security_headers: self.security_headers,
            metrics,
            terminals: self.terminals,
            auth: self.auth,
        }
    }

    pub fn terminals(self, terminals: Terminals) -> AppStateBuilder<S, P, O, H, M, Terminals, A> {
        AppStateBuilder {
            sessions: self.sessions,
            page: self.page,
            origin_guard: self.origin_guard,
            security_headers: self.security_headers,
            metrics: self.metrics,
            terminals,
            auth: self.auth,
        }
    }

    pub fn auth(self, auth: AuthService) -> AppStateBuilder<S, P, O, H, M, T, AuthService> {
        AppStateBuilder {
            sessions: self.sessions,
            page: self.page,
            origin_guard: self.origin_guard,
            security_headers: self.security_headers,
            metrics: self.metrics,
            terminals: self.terminals,
            auth,
        }
    }
}

impl
    AppStateBuilder<
        SessionService,
        Page,
        OriginGuard,
        SecurityHeaders,
        PrometheusHandle,
        Terminals,
        AuthService,
    >
{
    #[must_use]
    pub fn build(self) -> AppState {
        AppState {
            sessions: self.sessions,
            page: self.page,
            origin_guard: self.origin_guard,
            security_headers: self.security_headers,
            metrics: self.metrics,
            terminals: self.terminals,
            auth: self.auth,
        }
    }
}
