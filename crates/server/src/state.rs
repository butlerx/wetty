//! [`AppState`]: what the routes and middleware share.

use metrics_exporter_prometheus::PrometheusHandle;

use crate::config::AuthConfig;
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
    rex: Option<crate::services::rex::RexService>,
}

impl AppState {
    #[must_use]
    pub fn new(
        sessions: SessionService,
        page: Page,
        origin_guard: OriginGuard,
        security_headers: SecurityHeaders,
        metrics: PrometheusHandle,
        terminals: Terminals,
    ) -> Self {
        Self {
            sessions,
            page,
            origin_guard,
            security_headers,
            metrics,
            terminals,
            auth: AuthService::new(AuthConfig::default()),
            rex: None,
        }
    }

    #[must_use]
    pub fn with_auth(mut self, auth: AuthService) -> Self {
        self.auth = auth;
        self
    }

    #[must_use]
    pub fn auth(&self) -> &AuthService {
        &self.auth
    }

    #[must_use]
    pub fn with_rex(mut self, rex: Option<crate::services::rex::RexService>) -> Self {
        self.rex = rex;
        self
    }

    #[must_use]
    pub fn rex(&self) -> Option<&crate::services::rex::RexService> {
        self.rex.as_ref()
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
