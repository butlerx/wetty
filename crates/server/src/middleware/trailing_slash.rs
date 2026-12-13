//! The fallback: `/path/` redirects to `/path`; anything else is not found.

use axum::extract::OriginalUri;
use axum::response::{IntoResponse, Redirect, Response};
use http::StatusCode;

use crate::routes::problem::problem;

/// Redirects a path with a trailing slash to the same path without it.
pub async fn redirect(OriginalUri(uri): OriginalUri) -> Response {
    let path = uri.path();
    match path.strip_suffix('/').filter(|trimmed| !trimmed.is_empty()) {
        Some(trimmed) => {
            let target = uri
                .query()
                .map_or_else(|| trimmed.to_owned(), |query| format!("{trimmed}?{query}"));
            Redirect::permanent(safe_target(&target)).into_response()
        }
        None => problem(
            StatusCode::NOT_FOUND,
            "not-found",
            "Nothing is served at this path",
        ),
    }
}

/// `target` when it stays on this host, otherwise `/`. `//evil.com` and
/// `/\evil.com` are read by browsers as another host.
fn safe_target(target: &str) -> &str {
    let mut chars = target.chars();
    match (chars.next(), chars.next()) {
        (Some('/'), Some('/' | '\\')) => "/",
        (Some('/'), _) => target,
        _ => "/",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_paths_are_kept() {
        assert_eq!(safe_target("/wetty"), "/wetty");
        assert_eq!(safe_target("/wetty?x=1"), "/wetty?x=1");
    }

    #[test]
    fn targets_that_leave_the_host_go_to_the_root() {
        assert_eq!(safe_target("//evil.com"), "/");
        assert_eq!(safe_target("/\\evil.com"), "/");
        assert_eq!(safe_target("https://evil.com"), "/");
    }
}
