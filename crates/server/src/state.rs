//! [`AppState`]: what the routes and middleware share.

use metrics_exporter_prometheus::PrometheusHandle;

use crate::middleware::{OriginGuard, SecurityHeaders};
use crate::routes::pages::Page;
use crate::routes::terminals::Terminals;
use crate::services::sessions::SessionService;

#[derive(Debug, Clone)]
pub struct AppState {
    sessions: SessionService,
    page: Page,
    origin_guard: OriginGuard,
    security_headers: SecurityHeaders,
    metrics: PrometheusHandle,
    terminals: Terminals,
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
        }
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
