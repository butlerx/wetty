//! What an `ssh` command line and OpenSSH configuration files mean for one host.

mod destination;
mod files;
mod glob;
mod include;
mod settle;
#[cfg(test)]
mod testing;
mod tokens;

use std::path::PathBuf;
use std::time::Duration;

use russh::Preferred;
use ssh2_config::AddressFamily;

use super::auth::Method;
use super::host_keys::HostKeyPolicy;
use super::{BackendError, SshBackendError};
use crate::{config::CommandConfig, services::commands};
use destination::target;
pub(super) use destination::{host, user};
pub(super) use files::Files;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Agent {
    Environment,
    Disabled,
    Socket(PathBuf),
}

/// How to reach a host that isn't connected to directly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Proxy {
    Direct,
    /// `ProxyJump`: SSH servers to pass through, nearest first.
    Jump(Vec<String>),
    /// `ProxyCommand`: a program whose input and output are the connection.
    Command(String),
}

/// A key file to offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Identity {
    pub path: PathBuf,
    pub source: Source,
}

/// Who named a key file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Source {
    /// `WeTTY`'s own setting, `ssh.key`.
    Operator,
    /// An `IdentityFile` in the files.
    Files,
    /// Nobody: it is one `ssh` always looks for.
    Usual,
}

/// Everything needed to connect to one host and sign in.
#[derive(Clone)]
pub(super) struct Resolved {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub methods: Vec<Method>,
    pub password_prompts: usize,
    pub known_hosts: Vec<PathBuf>,
    /// Read for keys, but never written.
    pub system_known_hosts: Vec<PathBuf>,
    /// The name keys are recorded under, when it isn't the host's (`HostKeyAlias`).
    pub host_key_alias: Option<String>,
    pub policy: HostKeyPolicy,
    pub identities: Vec<Identity>,
    pub certificates: Vec<PathBuf>,
    pub agent: Agent,
    pub identities_only: bool,
    pub proxy: Proxy,
    pub connect_timeout: Duration,
    pub address_family: Option<AddressFamily>,
    pub environment: Vec<(String, String)>,
    /// `RemoteCommand`, for when nothing else names a command.
    pub command: Option<String>,
    pub preferred: Preferred,
    /// Whether `ssh.pass` may be sent here: never to a server the page chose.
    pub takes_server_password: bool,
}

/// What the `ssh` command line for a host would say. It wins over the files.
#[derive(Clone, Copy, Default)]
pub(super) struct CommandLine<'a> {
    /// The host as written, before `HostName` replaces it.
    pub alias: &'a str,
    pub port: Option<u16>,
    pub user: Option<&'a str>,
    /// `PreferredAuthentications`; `None` leaves it to the files.
    pub auth: Option<&'a str>,
    pub known_hosts: Option<&'a str>,
    pub key: Option<&'a str>,
    pub command: Option<&'a str>,
}

/// Whether resolving may run the operator's `Match exec` commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MatchExec {
    Run,
    Skip,
}

/// Settles how to reach the page's host as `user`, who was already chosen.
pub(super) fn resolve(
    config: &CommandConfig,
    connection: &commands::Connection,
    user: &str,
    command: Option<&str>,
    exec: MatchExec,
) -> Result<(Files, Resolved), BackendError> {
    let target = target(config, connection)?;
    let port = match &target.port {
        Some(value) => value.parse().map_err(|_| SshBackendError::InvalidPort {
            value: value.clone(),
        })?,
        None => config.ssh.port,
    };
    let files = Files::load(config.ssh.config.as_deref())?;
    // A host from the page replaces `user@host` as a whole: without a user in
    // it, the files or WeTTY's own account name one, as with `ssh <host>`.
    let user = if target.from_page && connection.verified_username().is_none() {
        target.user.as_ref().map(|(user, _)| user.as_str())
    } else {
        Some(user)
    };
    let line = CommandLine {
        alias: &target.alias,
        port: Some(port),
        user,
        auth: Some(config.ssh.auth.as_str()).filter(|auth| *auth != "none"),
        known_hosts: config.ssh.known_hosts.as_deref(),
        key: config.ssh.key.as_deref(),
        command,
    };
    let resolved = Resolved {
        takes_server_password: !target.from_page && port == config.ssh.port,
        ..files.settle(&line, exec)?
    };
    Ok((files, resolved))
}

#[cfg(test)]
mod tests {
    use super::super::testing::{config, referer};
    use super::files::local_user;
    use super::testing::Fixture;
    use super::*;

    fn target(
        config: &CommandConfig,
        connection: &commands::Connection,
        user: &str,
    ) -> Result<Resolved, BackendError> {
        resolve(config, connection, user, None, MatchExec::Skip).map(|(_, target)| target)
    }

    #[test]
    fn allowed_url_alias_port_and_user_are_resolved_together() {
        let fixture = Fixture::new();
        let mut config = fixture.config("Host alias\n HostName first.example\nHost remote\n HostName resolved.example\n Port 2222\n User file-user\n");
        config.ssh.user = Some("original".into());
        let connection = commands::Connection {
            referer: Some("http://localhost/wetty?host=url-user%40remote&port=2200".into()),
            ..Default::default()
        };
        let target = |config: &CommandConfig| {
            let user = user(config, &connection).expect("allowed").expect("a user");
            resolve(config, &connection, &user, None, MatchExec::Skip)
                .map(|(_, target)| (target.user, target.host, target.port))
                .expect("target")
        };
        assert_eq!(
            target(&config),
            ("original".into(), "first.example".into(), 22)
        );
        config.ssh.allow_remote_hosts = true;
        assert_eq!(
            target(&config),
            ("url-user".into(), "resolved.example".into(), 2200)
        );
    }

    #[test]
    fn a_host_from_the_page_without_a_user_goes_by_the_files_then_wettys_account() {
        let fixture = Fixture::new();
        let mut config = fixture.config("Host remote\n User file-user\n");
        config.ssh.allow_remote_hosts = true;
        for (host, expected) in [
            ("remote", Some("file-user".to_owned())),
            ("other", local_user()),
        ] {
            let connection = commands::Connection {
                referer: Some(format!("http://localhost/wetty?host={host}")),
                ..Default::default()
            };
            // The visitor is still asked for a name first.
            assert_eq!(user(&config, &connection).expect("asks"), None);
            let (_, target) =
                resolve(&config, &connection, "typed", None, MatchExec::Skip).expect("resolved");
            assert_eq!(Some(target.user), expected);
        }
    }

    #[test]
    fn only_the_configured_server_takes_the_servers_password() {
        let mut config = config();
        for (allowed, page, takes) in [
            (true, &[][..], true),
            (true, &[("host", "other.example.com")], false),
            (true, &[("port", "2022")], false),
            (
                false,
                &[("host", "other.example.com"), ("port", "2022")],
                true,
            ),
        ] {
            config.ssh.allow_remote_hosts = allowed;
            let resolved = target(&config, &referer(page), "alice").expect("resolved");
            assert_eq!(resolved.takes_server_password, takes, "{allowed} {page:?}");
        }
    }

    #[test]
    fn destination_ignores_url_overrides_without_permission() {
        let config = config();
        let connection = referer(&[("host", "mallory@other.example.com"), ("port", "2022")]);
        let destination = target(&config, &connection, "alice").expect("configured target");
        assert_eq!(destination.host, "ssh.example.com");
        assert_eq!(destination.user, "alice");
        assert_eq!(destination.port, 22);
    }

    #[test]
    fn destination_preserves_allowed_host_and_port_overrides() {
        let mut config = config();
        config.ssh.allow_remote_hosts = true;
        let connection = referer(&[("host", "bob@[::1]"), ("port", "2022")]);
        let destination = target(&config, &connection, "alice").expect("URL target");
        assert_eq!(destination.host, "::1");
        assert_eq!(destination.user, "bob");
        assert_eq!(destination.port, 2022);
    }

    #[test]
    fn destination_rejects_invalid_hosts_usernames_and_ports() {
        for host in [
            "",
            "alice@",
            "@host",
            "white space",
            "host\0name",
            "[::1",
            "::1]",
            "[not-ipv6]",
            "example.com:2222",
            "host/path",
            "host?query",
        ] {
            let mut config = config();
            config.ssh.host = host.into();
            assert!(
                matches!(
                    target(&config, &commands::Connection::default(), "alice"),
                    Err(BackendError::Ssh(
                        SshBackendError::InvalidDestination { .. }
                            | SshBackendError::InvalidBracketedHost { .. }
                    ))
                ),
                "invalid host {host:?}"
            );
        }
        for user in ["", "alice\0suffix", "alice\nsuffix"] {
            assert!(target(&config(), &commands::Connection::default(), user).is_err());
        }
        let mut config = config();
        config.ssh.port = 0;
        assert!(target(&config, &commands::Connection::default(), "alice").is_err());
        config.ssh.port = 22;
        config.ssh.allow_remote_hosts = true;
        for port in ["", "0", "-1", "65536", "port"] {
            let error = target(&config, &referer(&[("port", port)]), "alice")
                .err()
                .expect("invalid port");
            if port == "0" {
                assert!(matches!(
                    error,
                    BackendError::Ssh(SshBackendError::ZeroPort)
                ));
            } else {
                assert!(
                    matches!(error, BackendError::Ssh(SshBackendError::InvalidPort { value, .. }) if value == port)
                );
            }
        }
    }
}
