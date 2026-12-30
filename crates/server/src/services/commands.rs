//! Deciding the command a session runs: a local `login`, or `ssh` to the
//! configured host. Pure functions over the connection's details.

mod log_safety;
mod shell;
mod ssh;

use std::collections::HashMap;
use std::net::IpAddr;

pub use log_safety::LogSafeArgs;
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
    /// Verified browser identity and bounded authorization lease, never a raw header.
    pub authorization: Option<crate::services::auth::Authorized>,
    pub session_id: Option<String>,
    pub block_id: Option<String>,
}

impl Connection {
    /// The username PAM or a trusted proxy vouched for; `None` for anonymous visits.
    #[must_use]
    pub fn verified_username(&self) -> Option<&str> {
        self.authorization
            .as_ref()
            .and_then(crate::services::auth::Authorized::verified_username)
    }
}

/// The command for a session, or what is still needed to build it.
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    /// Run this now.
    Ready(Vec<String>),
    /// Ask the browser for a username, then call [`CommandConfig::ssh_command`].
    NeedsUsername,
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

    /// Plans the command for `connection`.
    #[must_use]
    pub fn plan(&self, connection: &Connection, is_root: bool) -> Plan {
        if self.default_backend(is_root) == BackendKind::Pty {
            return Plan::Ready(login_command(&self.command, connection.remote_address));
        }
        username(
            connection,
            self.ssh.user.as_deref(),
            self.ssh.holds_credentials(),
        )
        .map_or(Plan::NeedsUsername, |user| {
            Plan::Ready(self.ssh_command(connection, user))
        })
    }

    /// The `ssh` command for `user`, with any query parameters the config allows.
    #[must_use]
    pub fn ssh_command(&self, connection: &Connection, user: &str) -> Vec<String> {
        let ssh = &self.ssh;
        let overrides = url_overrides(
            connection.referer.as_deref(),
            ssh.allow_remote_hosts,
            ssh.allow_remote_command,
        );
        let address = format!("{}@{}", escape_username(user), ssh.host);
        let port = ssh.port.to_string();
        ssh::command(&ssh::Options {
            host: overrides.get("host").map_or(&address, String::as_str),
            port: overrides.get("port").map_or(&port, String::as_str),
            pass: ssh.pass.as_ref().map(crate::config::Secret::expose),
            command: overrides
                .get("command")
                .map_or(&self.command, String::as_str),
            path: overrides.get("path").map(String::as_str),
            auth: &ssh.auth,
            known_hosts: &ssh.known_hosts,
            config: ssh.config.as_deref(),
            key: ssh.key.as_deref(),
        })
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

/// The SSH user from, in order: a `/ssh/<user>` page, the configured user, or
/// the identity the visitor signed in with.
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
        .referer
        .as_deref()
        .and_then(user_from_path)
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
    use crate::config::{Secret, SshConfig};

    fn config(user: Option<&str>) -> CommandConfig {
        CommandConfig {
            ssh: SshConfig {
                user: user.map(str::to_owned),
                host: "ssh.example.com".into(),
                auth: "password".into(),
                port: 22,
                known_hosts: "/dev/null".into(),
                allow_remote_hosts: false,
                allow_remote_command: false,
                pass: None,
                key: None,
                config: None,
                config_overrides: crate::config::SshConfigOverrides::default(),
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

    fn destination(args: &[String]) -> &str {
        let dashes = args
            .iter()
            .position(|arg| arg == "--")
            .expect("ssh args end with --");
        &args[dashes + 1]
    }

    #[test]
    fn root_on_localhost_runs_login_locally() {
        let mut config = config(None);
        config.ssh.host = "localhost".into();
        let connection = Connection {
            remote_address: Some(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 7))),
            ..Connection::default()
        };
        assert_eq!(
            config.plan(&connection, true),
            Plan::Ready(vec!["login".into(), "-h".into(), "10.0.0.7".into()])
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

    #[test]
    fn force_ssh_or_not_being_root_uses_ssh() {
        let mut config = config(Some("alice"));
        config.ssh.host = "localhost".into();
        assert!(
            matches!(config.plan(&Connection::default(), false), Plan::Ready(args) if args[0] == "ssh")
        );
        config.force_ssh = true;
        assert!(
            matches!(config.plan(&Connection::default(), true), Plan::Ready(args) if args[0] == "ssh")
        );
    }

    #[tokio::test]
    async fn a_signed_in_visitor_cannot_pick_the_user_for_the_servers_credentials() {
        let connection = Connection {
            authorization: Some(crate::services::auth::testing::signed_in("alice").await),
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
            authorization: Some(crate::services::auth::testing::signed_in("anonymous").await),
            ..referer("https://w.example.com/ssh/root")
        };
        assert_eq!(username(&connection, None, true), Some("anonymous"));
    }

    #[test]
    fn the_user_comes_from_an_ssh_page_without_its_query() {
        let Plan::Ready(args) = config(Some("configured"))
            .plan(&referer("https://w.example.com/wetty/ssh/bob?x=1"), false)
        else {
            panic!("expected a ready plan");
        };
        assert_eq!(destination(&args), "bob@ssh.example.com");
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
        assert_eq!(
            config(None).plan(&Connection::default(), false),
            Plan::NeedsUsername
        );
        assert_eq!(
            config(Some("")).plan(&Connection::default(), false),
            Plan::NeedsUsername
        );
    }

    #[test]
    fn usernames_are_stripped_of_shell_and_option_characters() {
        let args = config(None).ssh_command(&Connection::default(), "-oProxyCommand=`id`");
        assert_eq!(destination(&args), "oProxyCommandid@ssh.example.com");
    }

    #[test]
    fn query_parameters_are_ignored_unless_allowed() {
        let connection =
            referer("https://w.example.com/?host=evil.com&port=2222&command=id&path=/tmp&pass=x");
        let args = config(None).ssh_command(&connection, "alice");
        assert_eq!(destination(&args), "alice@ssh.example.com");
        assert!(
            !args
                .iter()
                .any(|arg| arg.contains("evil") || arg == "id" || arg == "2222" || arg == "x")
        );
    }

    #[test]
    fn allowed_query_parameters_choose_the_destination_and_command() {
        let mut config = config(None);
        config.ssh.allow_remote_hosts = true;
        config.ssh.allow_remote_command = true;
        let args = config.ssh_command(
            &referer(
                "https://w.example.com/?host=other.example.com&port=2222&command=htop&path=/srv",
            ),
            "alice",
        );
        assert_eq!(destination(&args), "other.example.com");
        assert!(args.windows(2).any(|pair| pair == ["-p", "2222"]));
        assert_eq!(
            args.last().map(String::as_str),
            Some("$SHELL -c 'cd '\\''/srv'\\'';htop'")
        );
    }

    #[test]
    fn the_configured_password_is_passed_to_sshpass() {
        let mut config = config(None);
        config.ssh.pass = Some(Secret::new("hunter2".into()));
        let args = config.ssh_command(&Connection::default(), "alice");
        assert_eq!(&args[..3], ["sshpass", "-p", "hunter2"]);
    }
}
