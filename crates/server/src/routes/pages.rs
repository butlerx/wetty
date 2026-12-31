//! The terminal page: `GET {base}` and `GET {base}/ssh/{user}`.

use std::sync::Arc;

use askama::Template;
use axum::Router;
use axum::extract::State;
use axum::response::Html;
use axum::routing::get;
use bytes::Bytes;

use crate::config::{AssetMode, AuthMode, BasePath, Transport};
use crate::state::AppState;

/// `templates/index.html`, checked against these fields at compile time. Askama HTML-escapes
/// every value.
#[derive(Template)]
#[template(path = "index.html")]
struct IndexTemplate<'a> {
    base: &'a str,
    title: &'a str,
    transport: &'static str,
    /// Whether the client signs in before it opens a terminal.
    auth: &'static str,
    scripts: &'static [&'static str],
}

/// The rendered page. The same for every request, so rendered once.
#[derive(Debug, Clone)]
pub struct Page {
    html: Bytes,
    base: BasePath,
}

impl Page {
    /// Renders the page for `base`, titled `title`.
    ///
    /// # Panics
    ///
    /// Never in practice: the template only formats strings, which can't fail.
    #[must_use]
    pub fn new(
        base: &BasePath,
        title: &str,
        transport: Transport,
        assets: AssetMode,
        auth: AuthMode,
    ) -> Self {
        let scripts: &[&str] = match assets {
            AssetMode::Production => &["wetty.js"],
            AssetMode::Development => &["dev.js", "wetty.js"],
        };
        let template = IndexTemplate {
            base: base.as_str(),
            title,
            transport: transport.into(),
            auth: auth.into(),
            scripts,
        };
        #[expect(
            clippy::expect_used,
            reason = "rendering strings into a string can't fail"
        )]
        let html = template.render().expect("render the terminal page");
        Self {
            html: Bytes::from(html),
            base: base.clone(),
        }
    }

    /// The path the page is served under.
    #[must_use]
    pub fn base(&self) -> &BasePath {
        &self.base
    }
}

/// The page group's routes.
pub fn routes(base: &BasePath) -> Router<Arc<AppState>> {
    Router::new()
        .route(base.index(), get(get_page))
        .route(&base.join("/ssh/{user}"), get(get_page))
}

/// The terminal page. A `/ssh/{user}` page names the user; the session reads it from the referer.
async fn get_page(State(state): State<Arc<AppState>>) -> Html<Bytes> {
    Html(state.page().html.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn html(page: &Page) -> &str {
        std::str::from_utf8(&page.html).expect("utf-8 page")
    }

    #[test]
    fn assets_are_under_the_base_path() {
        let page = Page::new(
            &BasePath::parse("/wetty/"),
            "WeTTY",
            Transport::Auto,
            AssetMode::Production,
            AuthMode::Disabled,
        );
        assert!(html(&page).contains(r#"href="/wetty/client/wetty.css""#));
        assert!(html(&page).contains(r#"src="/wetty/client/wetty.js""#));
        assert!(html(&page).contains(r#"data-base="/wetty""#));
        assert!(!html(&page).contains("dev.js"));
    }

    #[test]
    fn the_root_base_has_no_prefix() {
        let page = Page::new(
            &BasePath::parse("/"),
            "WeTTY",
            Transport::Auto,
            AssetMode::Production,
            AuthMode::Disabled,
        );
        assert!(html(&page).contains(r#"href="/client/favicon.svg""#));
    }

    #[test]
    fn the_base_path_is_escaped() {
        let page = Page::new(
            &BasePath::parse("/a\"b/"),
            "WeTTY",
            Transport::Auto,
            AssetMode::Production,
            AuthMode::Disabled,
        );
        assert!(!html(&page).contains(r#"/a"b/"#));
    }

    #[test]
    fn development_loads_dev_js_first() {
        let page = Page::new(
            &BasePath::parse("/"),
            "WeTTY",
            Transport::Auto,
            AssetMode::Development,
            AuthMode::Disabled,
        );
        let html = html(&page);
        let dev = html.find("dev.js").expect("dev.js");
        assert!(dev < html.find("wetty.js").expect("wetty.js"));
    }

    #[test]
    fn the_title_is_escaped() {
        let page = Page::new(
            &BasePath::parse("/"),
            "<script>alert(1)</script>",
            Transport::Auto,
            AssetMode::Production,
            AuthMode::Disabled,
        );
        assert!(html(&page).contains("<title>&#60;script&#62;alert(1)&#60;/script&#62;</title>"));
    }

    #[test]
    fn the_page_names_the_transport() {
        let page = Page::new(
            &BasePath::parse("/"),
            "WeTTY",
            Transport::EventStream,
            AssetMode::Production,
            AuthMode::Disabled,
        );
        assert!(
            html(&page)
                .contains(r#"<body data-transport="sse" data-auth="disabled" data-base="">"#)
        );
    }
}
