//! The browser client, embedded in release builds. Debug builds read it from
//! the repository's `build/` instead, so a rebuilt client needs no recompile.

use rust_embed::RustEmbed;
use wetty_server::config::EmbeddedFile;

#[derive(RustEmbed)]
#[folder = "../../build"]
#[include = "client/*"]
#[include = "sw.js"]
// Five times the size of the client itself, and only for debugging it.
#[exclude = "*.map"]
#[cfg_attr(debug_assertions, allow_missing = true)]
struct Client;

/// The client file at `path` in `build/`.
pub fn find(path: &str) -> Option<EmbeddedFile> {
    Client::get(path).map(|file| EmbeddedFile {
        content_type: file.metadata.mimetype().to_owned(),
        sha256: file.metadata.sha256_hash(),
        body: file.data,
    })
}
