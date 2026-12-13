//! The compiled client: `{base}/client/*` and `{base}/sw.js`.

use std::path::Path;
use std::sync::Arc;

use axum::Router;
use tower_http::services::{ServeDir, ServeFile};

use crate::config::BasePath;
use crate::state::AppState;

/// The asset group's routes, served from `build_dir`.
pub fn routes(base: &BasePath, build_dir: &Path) -> Router<Arc<AppState>> {
    Router::new()
        .nest_service(
            &base.join("/client"),
            ServeDir::new(build_dir.join("client")),
        )
        .route_service(
            &base.join("/sw.js"),
            ServeFile::new(build_dir.join("sw.js")),
        )
}
