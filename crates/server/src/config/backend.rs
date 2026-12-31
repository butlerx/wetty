//! Terminal backend selection, independent of the browser transport.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use strum::EnumString;

use super::CommandConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackendKind {
    Pty,
    Ssh,
    Rex,
}

/// The `--backend` value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, EnumString)]
#[strum(serialize_all = "lowercase")]
pub enum Backend {
    /// A local PTY for root on localhost, otherwise SSH: how `WeTTY` chose
    /// before there was a setting.
    #[default]
    Auto,
    Pty,
    Ssh,
    Rex,
}

impl Backend {
    /// The backend to run, settling [`Self::Auto`].
    #[must_use]
    pub fn resolve(self, commands: &CommandConfig, is_root: bool) -> BackendKind {
        match self {
            Self::Auto if !commands.force_ssh && is_root && is_localhost(&commands.ssh.host) => {
                BackendKind::Pty
            }
            Self::Auto | Self::Ssh => BackendKind::Ssh,
            Self::Pty => BackendKind::Pty,
            Self::Rex => BackendKind::Rex,
        }
    }
}

fn is_localhost(host: &str) -> bool {
    matches!(host, "localhost" | "0.0.0.0" | "127.0.0.1")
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
        let state = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from);
        Self {
            ownership_file: state_folder(state, &home).join("wetty/rex-owners.json"),
            user_sockets: BTreeMap::new(),
        }
    }
}

/// `XDG_STATE_HOME`, or its default when it is unset, empty or relative, as the
/// XDG Base Directory Specification requires.
fn state_folder(configured: Option<PathBuf>, home: &Path) -> PathBuf {
    configured
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".local/state"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SshConfig;

    #[test]
    fn only_an_absolute_xdg_state_home_is_used() {
        let home = Path::new("/home/wetty");
        assert_eq!(
            state_folder(Some("/var/state".into()), home),
            Path::new("/var/state")
        );
        for unusable in [None, Some(""), Some("state"), Some("./state")] {
            assert_eq!(
                state_folder(unusable.map(PathBuf::from), home),
                Path::new("/home/wetty/.local/state"),
                "{unusable:?}"
            );
        }
    }

    #[test]
    fn backends_are_read_by_their_exact_names() {
        for (backend, name) in [
            (Backend::Auto, "auto"),
            (Backend::Pty, "pty"),
            (Backend::Ssh, "ssh"),
            (Backend::Rex, "rex"),
        ] {
            assert_eq!(name.parse(), Ok(backend));
        }
        for name in ["", "SSH", "login"] {
            assert!(name.parse::<Backend>().is_err(), "{name:?}");
        }
    }

    fn commands() -> CommandConfig {
        CommandConfig {
            ssh: SshConfig {
                user: None,
                host: "ssh.example.com".into(),
                auth: "password".into(),
                port: 22,
                known_hosts: Some("/dev/null".into()),
                allow_remote_hosts: false,
                allow_remote_command: false,
                pass: None,
                key: None,
                config: None,
            },
            command: "login".into(),
            force_ssh: false,
        }
    }

    #[test]
    fn only_root_on_localhost_without_force_ssh_runs_login_locally() {
        let mut config = commands();
        assert_eq!(Backend::Auto.resolve(&config, true), BackendKind::Ssh);
        config.ssh.host = "localhost".into();
        assert_eq!(Backend::Auto.resolve(&config, true), BackendKind::Pty);
        assert_eq!(Backend::Auto.resolve(&config, false), BackendKind::Ssh);
        config.force_ssh = true;
        assert_eq!(Backend::Auto.resolve(&config, true), BackendKind::Ssh);
        assert_eq!(Backend::Pty.resolve(&config, false), BackendKind::Pty);
        assert_eq!(Backend::Rex.resolve(&config, false), BackendKind::Rex);
    }
}
