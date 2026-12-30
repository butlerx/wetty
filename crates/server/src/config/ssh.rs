//! [`SshConfig`]: how sessions reach the SSH server.

use std::fmt;

/// Which `WeTTY` options were explicitly provided, rather than supplied as defaults.
#[derive(Debug, Clone, Copy, Default)]
pub struct SshConfigOverrides {
    pub port: bool,
    pub auth: bool,
    pub known_hosts: bool,
}

/// SSH connection options.
#[derive(Debug, Clone)]
pub struct SshConfig {
    /// The user to log in as; `None` asks the browser, unless a header or the URL names one.
    pub user: Option<String>,
    pub host: String,
    /// Preferred authentication methods (`password`, `publickey,password`), or `none`.
    pub auth: String,
    pub port: u16,
    pub known_hosts: String,
    /// Let the `host` and `port` query parameters choose the SSH destination.
    pub allow_remote_hosts: bool,
    /// Let the `command` and `path` query parameters choose the remote command.
    pub allow_remote_command: bool,
    pub pass: Option<Secret>,
    /// A private key that logs in without a password.
    pub key: Option<String>,
    /// An alternative `ssh_config` (`ssh -F`).
    pub config: Option<String>,
    pub config_overrides: SshConfigOverrides,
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
