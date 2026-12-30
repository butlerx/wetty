//! Deciding what a session runs and as whom. Pure functions over the
//! connection's details.

mod shell;
mod ssh;

use std::collections::HashMap;
use std::net::IpAddr;

pub use shell::escape_username;
pub(crate) use ssh::remote_command;

use crate::config::{BackendKind, CommandConfig};

/// What the browser's connection says about who it is.
#[derive(Debug, Default, Clone)]
pub struct Connection {
    /// The `Referer` of the request that opened the terminal: the page the terminal is on.
    pub referer: Option<String>,
    /// The peer's address; `None` on a Unix socket.
    pub remote_address: Option<IpAddr>,
    /// A `Remote-User` header, when no proxy is configured to vouch for it. It
    /// only saves typing a name: the SSH server still asks for proof.
    pub remote_user: Option<String>,
    /// Verified browser identity and bounded authorization lease, never a raw header.
    pub authorization: Option<crate::services::auth::Authorized>,
    pub session_id: Option<String>,
    pub block_id: Option<String>,
}

impl Connection {
    /// The username a trusted proxy vouched for; `None` for anonymous visits.
    #[must_use]
    pub fn verified_username(&self) -> Option<&str> {
        self.authorization
            .as_ref()
            .and_then(crate::services::auth::Authorized::verified_username)
    }
}

impl CommandConfig {
    /// Legacy selection when an explicit backend was not configured.
    #[must_use]
    pub fn default_backend(&self, is_root: bool) -> BackendKind {
        if !self.force_ssh && is_root && is_localhost(&self.ssh.host) {
            BackendKind::Pty
        } else {
            BackendKind::Ssh
        }
    }

    /// Whether the page picked the SSH host with `?host=`, which also settles
    /// the user: a typed name is then not used.
    pub(crate) fn page_names_host(&self, connection: &Connection) -> bool {
        url_overrides(
            connection.referer.as_deref(),
            self.ssh.allow_remote_hosts,
            false,
        )
        .contains_key("host")
    }
}

fn is_localhost(host: &str) -> bool {
    matches!(host, "localhost" | "0.0.0.0" | "127.0.0.1")
}

/// `login -h <address>` for the `login` command, otherwise the command alone.
pub(crate) fn login_command(command: &str, remote_address: Option<IpAddr>) -> Vec<String> {
    if command == "login" {
        let host = remote_address.map_or_else(
            || "localhost".to_owned(),
            |ip| ip.to_canonical().to_string(),
        );
        vec!["login".to_owned(), "-h".to_owned(), host]
    } else {
        vec![command.to_owned()]
    }
}

/// The SSH user from, in order: a `Remote-User` header, a `/ssh/<user>` page,
/// the configured user, or the identity the visitor signed in with.
///
/// The page is the browser's choice. When the server signs in to SSH with its
/// own credentials (`server_credentials`), nothing later asks a signed-in
/// visitor to prove they may be that user, so the page is ignored for them.
pub(crate) fn username<'a>(
    connection: &'a Connection,
    configured: Option<&'a str>,
    server_credentials: bool,
) -> Option<&'a str> {
    let verified = connection.verified_username();
    connection
        .remote_user
        .as_deref()
        .filter(|user| !user.is_empty())
        .or_else(|| connection.referer.as_deref().and_then(user_from_path))
        .filter(|_| verified.is_none() || !server_credentials)
        .or(configured.filter(|user| !user.is_empty()))
        .or(verified)
}

/// The user from a referer ending in `/ssh/<user>`, without its query.
fn user_from_path(referer: &str) -> Option<&str> {
    let (before, user) = referer.rsplit_once("/ssh/")?;
    if before.is_empty() || user.is_empty() || user.contains('/') {
        return None;
    }
    Some(user.split('?').next().unwrap_or(user))
}

/// The query parameters of the referer the config lets choose the session.
pub(crate) fn url_overrides(
    referer: Option<&str>,
    allow_remote_hosts: bool,
    allow_remote_command: bool,
) -> HashMap<String, String> {
    let allowed = |key: &str| match key {
        "host" | "port" => allow_remote_hosts,
        "command" | "path" => allow_remote_command,
        _ => false,
    };
    let base = url::Url::parse("http://localhost").expect("a fixed, valid URL");
    base.join(referer.unwrap_or_default())
        .map(|url| {
            url.query_pairs()
                .filter(|(key, _)| allowed(key))
                .map(|(key, value)| (key.into_owned(), value.into_owned()))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;
    use crate::config::SshConfig;

    fn config(user: Option<&str>) -> CommandConfig {
        CommandConfig {
            ssh: SshConfig {
                user: user.map(str::to_owned),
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

    fn referer(url: &str) -> Connection {
        Connection {
            referer: Some(url.into()),
            ..Connection::default()
        }
    }

    #[test]
    fn only_root_on_localhost_without_force_ssh_runs_login_locally() {
        let mut config = config(None);
        assert_eq!(config.default_backend(true), BackendKind::Ssh);
        config.ssh.host = "localhost".into();
        assert_eq!(config.default_backend(true), BackendKind::Pty);
        assert_eq!(config.default_backend(false), BackendKind::Ssh);
        config.force_ssh = true;
        assert_eq!(config.default_backend(true), BackendKind::Ssh);
    }

    #[test]
    fn local_logins_name_the_visitors_address() {
        let address = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 7));
        assert_eq!(
            login_command("login", Some(address)),
            ["login", "-h", "10.0.0.7"]
        );
    }

    #[test]
    fn ipv4_mapped_addresses_are_shown_as_ipv4() {
        let mapped: IpAddr = "::ffff:192.168.1.5".parse().expect("valid address");
        assert_eq!(
            login_command("login", Some(mapped)),
            vec!["login", "-h", "192.168.1.5"]
        );
        assert_eq!(
            login_command("login", None),
            vec!["login", "-h", "localhost"]
        );
    }

    #[test]
    fn a_custom_local_command_runs_alone() {
        assert_eq!(login_command("bash -l", None), vec!["bash -l"]);
    }

    #[tokio::test]
    async fn a_signed_in_visitor_cannot_pick_the_user_for_the_servers_credentials() {
        let connection = Connection {
            authorization: Some(crate::services::auth::testing::signed_in("alice")),
            ..referer("https://w.example.com/ssh/root")
        };
        assert_eq!(username(&connection, None, true), Some("alice"));
        assert_eq!(username(&connection, Some("shared"), true), Some("shared"));
        // Without them, SSH itself still asks for that user's password.
        assert_eq!(username(&connection, None, false), Some("root"));
    }

    #[tokio::test]
    async fn an_identity_named_anonymous_is_still_a_verified_identity() {
        let connection = Connection {
            authorization: Some(crate::services::auth::testing::signed_in("anonymous")),
            ..referer("https://w.example.com/ssh/root")
        };
        assert_eq!(username(&connection, None, true), Some("anonymous"));
    }

    #[test]
    fn a_header_then_the_page_then_the_settings_name_the_user() {
        let mut connection = referer("https://w.example.com/wetty/ssh/bob?x=1");
        assert_eq!(username(&connection, Some("shared"), true), Some("bob"));
        connection.remote_user = Some("header".into());
        assert_eq!(username(&connection, Some("shared"), true), Some("header"));
        assert_eq!(
            username(&Connection::default(), Some("shared"), true),
            Some("shared")
        );
    }

    #[test]
    fn ssh_paths_that_do_not_end_in_a_user_are_ignored() {
        assert_eq!(user_from_path("https://w.example.com/ssh/bob/extra"), None);
        assert_eq!(user_from_path("https://w.example.com/ssh/"), None);
        assert_eq!(user_from_path("/ssh/bob"), None);
        assert_eq!(user_from_path("https://w.example.com/"), None);
    }

    #[test]
    fn with_no_user_anywhere_the_browser_is_asked() {
        assert_eq!(username(&Connection::default(), None, false), None);
        assert_eq!(username(&Connection::default(), Some(""), false), None);
    }

    #[test]
    fn query_parameters_are_ignored_unless_allowed() {
        let page = "https://w.example.com/?host=evil.com&port=2222&command=id&path=/tmp&pass=x";
        assert!(url_overrides(Some(page), false, false).is_empty());
        let allowed = url_overrides(Some(page), true, true);
        assert_eq!(allowed.len(), 4);
        assert_eq!(allowed["host"], "evil.com");
        assert!(!allowed.contains_key("pass"));
    }
}
