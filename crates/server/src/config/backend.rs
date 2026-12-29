//! Terminal backend selection, independent of the browser transport.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackendKind {
    Pty,
    Ssh,
    Rex,
}

impl BackendKind {
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pty" => Some(Self::Pty),
            "ssh" => Some(Self::Ssh),
            "rex" => Some(Self::Rex),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RexConfig {
    pub socket: PathBuf,
    /// A private, durable file assigning Rex session IDs to OS usernames.
    pub ownership_file: PathBuf,
    /// Operator-selected, account-isolated Rex sockets. No shared-account fallback.
    pub user_sockets: BTreeMap<String, PathBuf>,
}

impl Default for RexConfig {
    fn default() -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let state = std::env::var_os("XDG_STATE_HOME")
            .map_or_else(|| home.join(".local/state"), PathBuf::from);
        let socket = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .map_or_else(
                || state.join("rex/run/server.sock"),
                |dir| dir.join("rex/server.sock"),
            );
        Self {
            socket,
            ownership_file: state.join("wetty/rex-owners.json"),
            user_sockets: BTreeMap::new(),
        }
    }
}
