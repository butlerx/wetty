//! The terminal page: `GET {base}` and `GET {base}/ssh/{user}`.

use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::response::Html;
use axum::routing::get;
use bytes::Bytes;

use crate::config::{AssetMode, BasePath};
use crate::state::AppState;

const TEMPLATE: &str = include_str!("pages/index.html");

/// The rendered page. The same for every request, so rendered once.
#[derive(Debug, Clone)]
pub struct Page(Bytes);

impl Page {
    /// Renders the page for `base`, titled `title`.
    #[must_use]
    pub fn new(base: &BasePath, title: &str, assets: AssetMode) -> Self {
        let scripts: &[&str] = match assets {
            AssetMode::Production => &["wetty.js"],
            AssetMode::Development => &["dev.js", "wetty.js"],
        };
        let base = escape_html(base.as_str());
        let scripts = scripts
            .iter()
            .map(|file| {
                format!(r#"    <script type="module" src="{base}/client/{file}"></script>"#)
            })
            .collect::<Vec<_>>()
            .join("\n");
        let html = TEMPLATE
            .replace("{scripts}", &scripts)
            .replace("{title}", &escape_html(title))
            .replace("{base}", &base);
        Self(Bytes::from(html))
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
    Html(state.page().0.clone())
}

fn escape_html(text: &str) -> String {
    text.chars()
        .fold(String::with_capacity(text.len()), |mut escaped, c| {
            match c {
                '&' => escaped.push_str("&amp;"),
                '<' => escaped.push_str("&lt;"),
                '>' => escaped.push_str("&gt;"),
                '"' => escaped.push_str("&quot;"),
                '\'' => escaped.push_str("&#39;"),
                c => escaped.push(c),
            }
            escaped
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn html(page: &Page) -> &str {
        std::str::from_utf8(&page.0).expect("utf-8 page")
    }

    #[test]
    fn assets_are_under_the_base_path() {
        let page = Page::new(&BasePath::parse("/wetty/"), "WeTTY", AssetMode::Production);
        assert!(html(&page).contains(r#"href="/wetty/client/wetty.css""#));
        assert!(html(&page).contains(r#"src="/wetty/client/wetty.js""#));
        assert!(!html(&page).contains("dev.js"));
    }

    #[test]
    fn the_root_base_has_no_prefix() {
        let page = Page::new(&BasePath::parse("/"), "WeTTY", AssetMode::Production);
        assert!(html(&page).contains(r#"href="/client/favicon.svg""#));
    }

    #[test]
    fn development_loads_dev_js_first() {
        let page = Page::new(&BasePath::parse("/"), "WeTTY", AssetMode::Development);
        let html = html(&page);
        let dev = html.find("dev.js").expect("dev.js");
        assert!(dev < html.find("wetty.js").expect("wetty.js"));
    }

    #[test]
    fn the_title_is_escaped() {
        let page = Page::new(
            &BasePath::parse("/"),
            "<script>alert(1)</script>",
            AssetMode::Production,
        );
        assert!(html(&page).contains("<title>&lt;script&gt;alert(1)&lt;/script&gt;</title>"));
    }
}
