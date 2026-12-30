//! Terminal backend selection, independent of the browser transport.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use strum::EnumString;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, EnumString)]
#[serde(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase")]
pub enum BackendKind {
    Pty,
    Ssh,
    Rex,
}

#[derive(Debug, Clone)]
pub struct RexConfig {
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
        Self {
            ownership_file: state.join("wetty/rex-owners.json"),
            user_sockets: BTreeMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backends_are_read_by_their_exact_names() {
        for (backend, name) in [
            (BackendKind::Pty, "pty"),
            (BackendKind::Ssh, "ssh"),
            (BackendKind::Rex, "rex"),
        ] {
            assert_eq!(name.parse(), Ok(backend));
        }
        for name in ["", "SSH", "login"] {
            assert!(name.parse::<BackendKind>().is_err(), "{name:?}");
        }
    }
}
