//! The compiled client: `{base}/client/*` and `{base}/sw.js`.

use std::sync::Arc;

use axum::Router;
use axum::extract::Path;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use data_encoding::HEXLOWER;
use http::{HeaderMap, StatusCode, header};
use tower_http::services::{ServeDir, ServeFile};

use crate::config::{BasePath, ClientFiles, EmbeddedFile};
use crate::state::AppState;

/// The asset group's routes, served from `client`.
pub fn routes(base: &BasePath, client: &ClientFiles) -> Router<Arc<AppState>> {
    let (scripts, service_worker) = (base.join("/client"), base.join("/sw.js"));
    match client {
        ClientFiles::Directory(build_dir) => Router::new()
            .nest_service(&scripts, ServeDir::new(build_dir.join("client")))
            .route_service(&service_worker, ServeFile::new(build_dir.join("sw.js"))),
        ClientFiles::Embedded(find) => {
            let find = *find;
            Router::new()
                .route(
                    &format!("{scripts}/{{*path}}"),
                    get(
                        move |Path(path): Path<String>, headers: HeaderMap| async move {
                            respond(find(&format!("client/{path}")), &headers)
                        },
                    ),
                )
                .route(
                    &service_worker,
                    get(move |headers: HeaderMap| async move { respond(find("sw.js"), &headers) }),
                )
        }
    }
}

/// The file, or 304 when the browser already has it. The tag is weak because
/// the response may be compressed after this.
fn respond(file: Option<EmbeddedFile>, request: &HeaderMap) -> Response {
    let Some(file) = file else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let strong = format!("\"{}\"", HEXLOWER.encode(&file.sha256));
    // `*` is any version. Weak and strong tags compare equal here: RFC 9110, 13.1.2.
    let unchanged = request
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|tags| tags.to_str().ok())
        .flat_map(|tags| tags.split(','))
        .map(str::trim)
        .any(|known| known == "*" || known.strip_prefix("W/").unwrap_or(known) == strong);
    // no-cache: keep a copy, but ask whether an upgrade changed it.
    let caching = [
        (header::ETAG, format!("W/{strong}")),
        (header::CACHE_CONTROL, "no-cache".to_owned()),
    ];
    if unchanged {
        return (StatusCode::NOT_MODIFIED, caching).into_response();
    }
    let content_type = [(header::CONTENT_TYPE, file.content_type)];
    (caching, content_type, file.body).into_response()
}
