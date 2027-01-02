//! Which host the visitor goes to, and the account they may use there.

use std::net::Ipv6Addr;

use ssh2_config::HostParams;

use super::settle::{DEFAULT_IDENTITIES, allowed_methods};
use super::{BackendError, CommandLine, Files, MatchExec, SshBackendError};
use crate::config::CommandConfig;
use crate::services::backends::ssh::auth::Method;
use crate::services::backends::ssh::exec;
use crate::services::backends::ssh::paths::configured_path;
use crate::services::commands::{self, RemoteUser};

/// The account and host a browser's page asks for.
pub(crate) struct Target {
    pub alias: String,
    /// The user in `user@host`, and whether the browser supplied it.
    pub user: Option<(String, bool)>,
    pub port: Option<String>,
    /// The browser chose the host.
    pub from_page: bool,
}

impl Target {
    /// The page's port, or the configured one.
    pub(crate) fn port(&self, config: &CommandConfig) -> Result<u16, SshBackendError> {
        self.port.as_ref().map_or(Ok(config.ssh.port), |value| {
            value.parse().map_err(|_| SshBackendError::InvalidPort {
                value: value.clone(),
            })
        })
    }
}

pub(crate) fn target(
    config: &CommandConfig,
    connection: &commands::Connection,
) -> Result<Target, BackendError> {
    let overrides = commands::url_overrides(
        connection.referer.as_deref(),
        config.ssh.allow_remote_hosts,
        config.ssh.allow_remote_command,
    );
    let destination = overrides.get("host").unwrap_or(&config.ssh.host);
    let (user, alias) = destination
        .rsplit_once('@')
        .map_or((None, destination.as_str()), |(user, host)| {
            (Some(user), host)
        });
    let alias = host(alias)?;
    if let Some(user) = user {
        check_user(&alias, user)?;
    }
    Ok(Target {
        alias,
        user: user.map(|user| (user.to_owned(), overrides.contains_key("host"))),
        port: overrides.get("port").cloned(),
        from_page: overrides.contains_key("host"),
    })
}

/// The account to sign in as, or `None` to ask the browser.
///
/// The files' `User` only matters for a visitor a proxy signed in: `ssh` is
/// always given a username, so it never decides whether to ask for one.
///
/// # Errors
/// Refuses an invalid destination, an account the visitor may not use, and a
/// `Remote-User` header that names nobody.
pub(crate) fn user(
    config: &CommandConfig,
    connection: &commands::Connection,
    exec: MatchExec<'_>,
) -> Result<Option<String>, BackendError> {
    if connection.remote_user == RemoteUser::Unusable {
        return Err(SshBackendError::UnusableRemoteUser.into());
    }
    let target = target(config, connection)?;
    let checked = |user: Option<String>| {
        if let Some(user) = &user {
            check_user(&target.alias, user)?;
        }
        Ok(user)
    };
    let credentials = config.ssh.holds_credentials();
    if connection.verified_username().is_none() {
        return checked(select_user(config, connection, None, &target, credentials)?);
    }
    let files = Files::load(config.ssh.config.as_deref())?;
    let command = exec::requested(config, connection);
    let line = CommandLine {
        alias: &target.alias,
        port: Some(target.port(config)?),
        command: command.as_deref(),
        ..CommandLine::default()
    };
    let matched = files.query(&line, exec)?;
    let select =
        |credentials| select_user(config, connection, Some(&matched), &target, credentials);
    let credentials = credentials || gives_credentials(&config.ssh.auth, &matched);
    let user = checked(select(credentials)?)?;
    if credentials || user.is_none() {
        return Ok(user);
    }
    // A `Match user` block may hold a key for the very account that was chosen.
    let line = CommandLine {
        user: user.as_deref(),
        ..line
    };
    if gives_credentials(&config.ssh.auth, &files.query(&line, exec)?) {
        return checked(select(true)?);
    }
    Ok(user)
}

/// The account from, in order: the destination, the page, `WeTTY`'s settings,
/// the files or the visitor's sign-in.
///
/// # Errors
/// Refuses a browser's `?host=user@host` when the server would sign a verified
/// visitor in to somebody else's account; `/ssh/<user>` is bound by the same rule.
fn select_user(
    config: &CommandConfig,
    connection: &commands::Connection,
    matched: Option<&HostParams>,
    target: &Target,
    server_credentials: bool,
) -> Result<Option<String>, SshBackendError> {
    let configured = config
        .ssh
        .user
        .as_deref()
        .filter(|user| !user.is_empty())
        .or_else(|| matched.and_then(|params| params.user.as_deref()));
    let allowed = commands::username(connection, configured, server_credentials);
    // An unverified visitor is asked for a name even when the page has one, as
    // before; `resolve` then goes by the page.
    let user = target
        .user
        .as_ref()
        .filter(|(_, from_page)| !from_page || connection.verified_username().is_some())
        .map(|(user, _)| user.as_str());
    if let Some((user, true)) = &target.user
        && server_credentials
        && connection.verified_username().is_some()
        && allowed != Some(user)
    {
        return Err(SshBackendError::UserNotAllowed { user: user.clone() });
    }
    Ok(user.or(allowed).map(str::to_owned))
}

/// Whether the server could sign in by itself with what the files say.
fn gives_credentials(auth: &str, params: &HostParams) -> bool {
    names_credentials(params) || finds_usual_key(auth, params)
}

/// Whether the matched entries give the server a key or an agent of its own.
fn names_credentials(params: &HostParams) -> bool {
    params
        .identity_file
        .iter()
        .flatten()
        .any(|path| !path.as_os_str().eq_ignore_ascii_case("none"))
        || params
            .identity_agent
            .as_deref()
            .is_some_and(|agent| agent != "SSH_AUTH_SOCK" && !agent.eq_ignore_ascii_case("none"))
}

/// Whether the server would sign in with a key `ssh` looks for by itself.
fn finds_usual_key(auth: &str, params: &HostParams) -> bool {
    params.identity_file.is_none()
        && allowed_methods(Some(auth), params)
            .is_ok_and(|methods| methods.contains(&Method::PublicKey))
        && DEFAULT_IDENTITIES
            .iter()
            .any(|path| configured_path(path).is_ok_and(|path| path.exists()))
}

pub(crate) fn host(value: &str) -> Result<String, BackendError> {
    let host = if value.starts_with('[') || value.ends_with(']') {
        value
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .filter(|host| host.parse::<Ipv6Addr>().is_ok())
            .ok_or_else(|| SshBackendError::InvalidBracketedHost {
                host: value.to_owned(),
            })?
    } else {
        value
    };
    if host.is_empty()
        || host.chars().any(|c| c.is_whitespace() || c.is_control())
        || host.contains(['/', '\\', '[', ']', '?', '#'])
        || (host.contains(':') && host.parse::<Ipv6Addr>().is_err())
    {
        return Err(SshBackendError::InvalidDestination {
            host: host.to_owned(),
            user: String::new(),
        }
        .into());
    }
    Ok(host.to_owned())
}

pub(crate) fn check_user(host: &str, user: &str) -> Result<(), BackendError> {
    if user.is_empty() || user.chars().any(char::is_control) {
        return Err(SshBackendError::InvalidDestination {
            host: host.to_owned(),
            user: user.to_owned(),
        }
        .into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::testing::{Fixture, attempt, base};
    use super::super::{MatchExec, resolve};
    use super::*;
    use crate::services::auth::testing::signed_in;
    use crate::services::backends::ssh::testing::{config, referer};

    /// The files here name no commands to run.
    fn user(
        config: &CommandConfig,
        connection: &commands::Connection,
    ) -> Result<Option<String>, BackendError> {
        super::user(config, connection, MatchExec::Skip)
    }

    #[test]
    fn only_a_signed_in_visitor_is_given_the_files_user() {
        let fixture = Fixture::new();
        let mut config = fixture.config("Host alias\n User deploy\n");
        let mut connection = commands::Connection::default();
        assert_eq!(user(&config, &connection).expect("asks"), None);
        config.ssh.user = Some("explicit".into());
        assert_eq!(
            user(&config, &connection).expect("setting").as_deref(),
            Some("explicit")
        );
        connection.referer = Some("http://localhost/wetty/ssh/path-user".into());
        assert_eq!(
            user(&config, &connection).expect("page").as_deref(),
            Some("path-user")
        );
        config.ssh.user = None;
        config.ssh.host = "host-user@alias".into();
        assert_eq!(
            user(&config, &commands::Connection::default())
                .expect("destination")
                .as_deref(),
            Some("host-user")
        );
    }

    #[test]
    fn an_unusable_remote_user_is_refused_whatever_else_names_a_user() {
        let mut config = base();
        config.ssh.user = Some("shared".into());
        config.ssh.allow_remote_hosts = true;
        for page in ["/ssh/bob", "?host=bob%40alias", ""] {
            let connection = commands::Connection {
                referer: Some(format!("http://localhost/wetty{page}")),
                remote_user: RemoteUser::Unusable,
                ..Default::default()
            };
            assert!(
                matches!(
                    user(&config, &connection),
                    Err(BackendError::Ssh(SshBackendError::UnusableRemoteUser))
                ),
                "{page}"
            );
        }
    }

    #[test]
    fn asking_for_a_username_does_not_need_readable_files() {
        let mut config = base();
        config.ssh.config = Some("/nonexistent/config".into());
        let connection = commands::Connection::default();
        assert_eq!(user(&config, &connection).expect("asks"), None);
        assert!(matches!(
            attempt(&config, "alice"),
            Err(BackendError::Ssh(SshBackendError::ConfigRead { .. }))
        ));
    }

    #[tokio::test]
    async fn file_credentials_bind_a_signed_in_visitor_to_the_allowed_account() {
        let fixture = Fixture::new();
        for credential in ["IdentityFile /keys/file", "IdentityAgent /run/agent.sock"] {
            for (file_user, expected) in [("", "alice"), (" User deploy\n", "deploy")] {
                let mut config = fixture.config(&format!("Host alias\n{file_user} {credential}\n"));
                config.ssh.allow_remote_hosts = true;
                let mut connection = commands::Connection {
                    referer: Some("http://localhost/wetty/ssh/root".into()),
                    authorization: Some(signed_in("alice")),
                    ..Default::default()
                };
                let account = user(&config, &connection).expect("allowed account");
                assert_eq!(account.as_deref(), Some(expected));

                connection.referer = Some("http://localhost/wetty?host=root%40alias".into());
                assert!(matches!(
                    user(&config, &connection),
                    Err(BackendError::Ssh(SshBackendError::UserNotAllowed { user })) if user == "root"
                ));

                connection.referer =
                    Some(format!("http://localhost/wetty?host={expected}%40alias"));
                let account = user(&config, &connection).expect("own account");
                assert_eq!(account.as_deref(), Some(expected));
            }
        }
    }

    #[tokio::test]
    async fn credentials_in_match_blocks_bind_a_signed_in_visitor_too() {
        let fixture = Fixture::new();
        for criteria in ["user root", "command top"] {
            let mut config =
                fixture.config(&format!("Match {criteria}\n IdentityFile /keys/file\n"));
            config.ssh.allow_remote_hosts = true;
            config.ssh.allow_remote_command = true;
            let visit = |page: &str| commands::Connection {
                referer: Some(format!("http://localhost/wetty{page}")),
                authorization: Some(signed_in("alice")),
                ..Default::default()
            };
            let account = user(&config, &visit("/ssh/root?command=top")).expect("own account");
            assert_eq!(account.as_deref(), Some("alice"), "{criteria}");
            assert!(
                matches!(
                    user(&config, &visit("?host=root%40alias&command=top")),
                    Err(BackendError::Ssh(SshBackendError::UserNotAllowed { user })) if user == "root"
                ),
                "{criteria}"
            );
        }
    }

    #[test]
    fn only_usable_file_entries_count_as_credentials() {
        let fixture = Fixture::new();
        for (entry, expected) in [
            ("IdentityFile /keys/file", true),
            ("IdentityAgent /run/agent.sock", true),
            ("IdentityFile none", false),
            ("IdentityAgent none", false),
            ("IdentityAgent SSH_AUTH_SOCK", false),
            ("Port 2022", false),
        ] {
            let config = fixture.config(&format!("Host alias\n {entry}\n"));
            let path = config.ssh.config.as_deref().expect("config path");
            let line = CommandLine {
                alias: "alias",
                ..CommandLine::default()
            };
            let params = Files::load(Some(path))
                .and_then(|files| files.query(&line, MatchExec::Skip))
                .expect("parsed");
            assert_eq!(names_credentials(&params), expected, "{entry}");
        }
    }

    #[tokio::test]
    async fn a_signed_in_visitor_cannot_name_another_user_in_the_host_override() {
        let mut config = config();
        config.ssh.allow_remote_hosts = true;
        config.ssh.key = Some("/keys/wetty".into());
        let picking = |host| commands::Connection {
            authorization: Some(signed_in("alice")),
            ..referer(&[("host", host)])
        };
        let connection = picking("root@other.example.com");
        assert!(matches!(
            user(&config, &connection),
            Err(BackendError::Ssh(SshBackendError::UserNotAllowed { user })) if user == "root"
        ));
        for host in ["alice@other.example.com", "other.example.com"] {
            let connection = picking(host);
            let destination = resolve(&config, &connection, "alice", None, MatchExec::Skip)
                .expect("own account")
                .1;
            assert_eq!(destination.user, "alice");
            assert_eq!(destination.host, "other.example.com");
        }
    }
}
