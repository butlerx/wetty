//! [`SshConfig`]: how sessions reach the SSH server.

use std::fmt;

/// SSH connection options.
#[derive(Debug, Clone)]
pub struct SshConfig {
    /// The user to log in as; `None` asks the browser, unless the URL or their sign-in names one.
    pub user: Option<String>,
    pub host: String,
    /// Preferred authentication methods (`password`, `publickey,password`), or `none`.
    pub auth: String,
    pub port: u16,
    /// The `known_hosts` file the operator filled in; `None` remembers first keys.
    pub known_hosts: Option<String>,
    /// Let the `host` and `port` query parameters choose the SSH destination.
    pub allow_remote_hosts: bool,
    /// Let the `command` and `path` query parameters choose the remote command.
    pub allow_remote_command: bool,
    pub pass: Option<Secret>,
    /// A private key that logs in without a password.
    pub key: Option<String>,
    /// An alternative `ssh_config` (`ssh -F`), or `none`.
    pub config: Option<String>,
}

impl SshConfig {
    /// Whether the server can sign in to SSH itself, with a key, a password or
    /// an agent, so that a visitor is never asked to prove who they are there.
    #[must_use]
    pub fn holds_credentials(&self) -> bool {
        self.key.is_some() || self.pass.is_some() || std::env::var_os("SSH_AUTH_SOCK").is_some()
    }
}

/// A value that must not reach logs. `Debug` prints `[redacted]`.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    #[must_use]
    pub fn new(value: String) -> Self {
        Self(value)
    }

    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_redacted_in_debug_output() {
        assert_eq!(format!("{:?}", Secret::new("hunter2".into())), "[redacted]");
    }
}
