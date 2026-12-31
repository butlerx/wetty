//! Fixtures shared by the unit tests.

use super::{CommandConfig, SshConfig};

/// SSH to `ssh.example.com` with a password, allowing the page nothing.
pub(crate) fn commands() -> CommandConfig {
    CommandConfig {
        ssh: SshConfig {
            user: None,
            host: "ssh.example.com".into(),
            auth: "password".into(),
            port: 22,
            known_hosts: None,
            allow_remote_hosts: false,
            allow_remote_command: false,
            pass: None,
            key: None,
            config: None,
        },
        command: "login".into(),
        force_ssh: true,
    }
}
