//! Deciding what a session runs and as whom. Pure functions over the
//! connection's details.

mod shell;

use std::collections::HashMap;
use std::net::IpAddr;

use http::{HeaderMap, HeaderName};

pub use shell::escape_username;
pub(crate) use shell::quote;

use crate::config::CommandConfig;
use crate::services::auth::Authorized;

/// The name in a `Remote-User` header, when no proxy is configured to vouch for it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum RemoteUser {
    #[default]
    Absent,
    Named(String),
    /// The header is there but names no account: whoever sent it meant somebody,
    /// so neither the page nor the settings may name another user instead.
    Unusable,
}

impl RemoteUser {
    /// Reads `header`. A name is used exactly as sent or not at all: without the
    /// characters [`escape_username`] drops, it could be another user's.
    #[must_use]
    pub fn from_headers(headers: &HeaderMap, header: &HeaderName) -> Self {
        let mut values = headers.get_all(header).iter();
        let Some(value) = values.next() else {
            return Self::Absent;
        };
        value
            .to_str()
            .ok()
            .filter(|name| values.next().is_none() && !name.is_empty())
            .filter(|name| escape_username(name) == **name)
            .map_or(Self::Unusable, |name| Self::Named(name.to_owned()))
    }
}

/// What the browser's connection says about who it is.
#[derive(Debug, Default, Clone)]
pub struct Connection {
    /// The `Referer` of the request that opened the terminal: the page the
    /// terminal is on, without the server's base path.
    pub referer: Option<String>,
    /// The peer's address; `None` on a Unix socket.
    pub remote_address: Option<IpAddr>,
    /// A `Remote-User` header, when no proxy is configured to vouch for it. It
    /// only saves typing a name: the SSH server still asks for proof.
    pub remote_user: RemoteUser,
    /// Verified browser identity and bounded authorization lease, never a raw header.
    pub authorization: Option<Authorized>,
    pub session_id: Option<String>,
    pub block_id: Option<String>,
}

impl Connection {
    /// The username a trusted proxy vouched for; `None` for anonymous visits.
    #[must_use]
    pub fn verified_username(&self) -> Option<&str> {
        self.authorization
            .as_ref()
            .and_then(Authorized::verified_username)
    }

    /// Resolves when the visitor's sign-in ends; never, without one.
    pub(crate) async fn expired(&self) {
        match &self.authorization {
            Some(authorization) => authorization.expired().await,
            None => std::future::pending().await,
        }
    }
}

impl CommandConfig {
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

/// Supply the peer address to system login. Only split configured local commands,
/// never the peer address or a command destined for an SSH server.
pub(crate) fn login_command(
    command: &str,
    remote_address: Option<IpAddr>,
) -> Result<Vec<String>, shell_words::ParseError> {
    if command == "login" {
        let host = remote_address.map_or_else(
            || "localhost".to_owned(),
            |ip| ip.to_canonical().to_string(),
        );
        Ok(vec!["login".to_owned(), "-h".to_owned(), host])
    } else {
        shell_words::split(command)
    }
}

/// The SSH user from, in order: a `Remote-User` header, a `/ssh/<user>` page,
/// the configured user, or the identity the visitor signed in with. `None` for
/// an unusable header, which callers refuse before asking for a name.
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
    let named = match &connection.remote_user {
        RemoteUser::Absent => None,
        RemoteUser::Named(user) => Some(user.as_str()),
        RemoteUser::Unusable => return None,
    };
    named
        .or_else(|| connection.referer.as_deref().and_then(user_from_path))
        .filter(|_| verified.is_none() || !server_credentials)
        .or(configured.filter(|user| !user.is_empty()))
        .or(verified)
}

/// The user from a referer ending in `/ssh/<user>`, without its query.
fn user_from_path(referer: &str) -> Option<&str> {
    // The query first: its values may have slashes of their own.
    let page = referer.split(['?', '#']).next()?;
    page.rsplit_once("/ssh/")
        .filter(|(before, user)| !before.is_empty() && !user.is_empty() && !user.contains('/'))
        .map(|(_, user)| user)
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

    use http::HeaderValue;

    use super::*;
    use crate::services::auth::testing::signed_in;

    fn referer(url: &str) -> Connection {
        Connection {
            referer: Some(url.into()),
            ..Connection::default()
        }
    }

    #[test]
    fn local_logins_name_the_visitors_address() {
        let address = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 7));
        assert_eq!(
            login_command("login", Some(address)).expect("login"),
            ["login", "-h", "10.0.0.7"]
        );
    }

    #[test]
    fn ipv4_mapped_addresses_are_shown_as_ipv4() {
        let mapped: IpAddr = "::ffff:192.168.1.5".parse().expect("valid address");
        assert_eq!(
            login_command("login", Some(mapped)).expect("login"),
            vec!["login", "-h", "192.168.1.5"]
        );
        assert_eq!(
            login_command("login", None).expect("login"),
            vec!["login", "-h", "localhost"]
        );
    }

    #[test]
    fn custom_commands_split_quoted_arguments_without_expansion() {
        let command = r#""/my shell" -l 'one two' three\ four "" ${HOME} ; *"#;
        let args = login_command(command, None).expect("valid command");
        assert_eq!(&args[..4], ["/my shell", "-l", "one two", "three four"]);
        assert_eq!(&args[4..], ["", "${HOME}", ";", "*"]);
    }

    #[tokio::test]
    async fn a_signed_in_visitor_cannot_pick_the_user_for_the_servers_credentials() {
        let connection = Connection {
            authorization: Some(signed_in("alice")),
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
            authorization: Some(signed_in("anonymous")),
            ..referer("https://w.example.com/ssh/root")
        };
        assert_eq!(username(&connection, None, true), Some("anonymous"));
    }

    #[test]
    fn a_header_then_the_page_then_the_settings_name_the_user() {
        let mut connection = referer("https://w.example.com/wetty/ssh/bob?x=1");
        assert_eq!(username(&connection, Some("shared"), true), Some("bob"));
        connection.remote_user = RemoteUser::Named("header".into());
        assert_eq!(username(&connection, Some("shared"), true), Some("header"));
        assert_eq!(
            username(&Connection::default(), Some("shared"), true),
            Some("shared")
        );
    }

    #[test]
    fn a_header_is_used_exactly_as_sent_or_not_at_all() {
        let header = HeaderName::from_static("remote-user");
        let sent = |values: &[&str]| {
            let headers = values
                .iter()
                .map(|value| {
                    let value = HeaderValue::from_bytes(value.as_bytes()).expect("header");
                    (header.clone(), value)
                })
                .collect();
            RemoteUser::from_headers(&headers, &header)
        };
        assert_eq!(sent(&[]), RemoteUser::Absent);
        for name in ["alice", "bob.jones\\COM@ultra-machine_dir"] {
            assert_eq!(sent(&[name]), RemoteUser::Named(name.into()));
        }
        for names in [
            &["josé"][..],
            &["bo+b"],
            &["bo b"],
            &["-bob"],
            &["+++"],
            &[""],
            &["alice", "bob"],
        ] {
            assert_eq!(sent(names), RemoteUser::Unusable, "{names:?}");
        }
    }

    #[test]
    fn an_unusable_header_lets_nothing_else_name_the_user() {
        let connection = Connection {
            remote_user: RemoteUser::Unusable,
            ..referer("https://w.example.com/ssh/bob")
        };
        assert_eq!(username(&connection, Some("shared"), true), None);
    }

    #[test]
    fn ssh_paths_that_do_not_end_in_a_user_are_ignored() {
        assert_eq!(user_from_path("https://w.example.com/ssh/bob/extra"), None);
        assert_eq!(user_from_path("https://w.example.com/ssh/"), None);
        assert_eq!(user_from_path("/ssh/bob"), None);
        assert_eq!(user_from_path("https://w.example.com/"), None);
    }

    #[test]
    fn slashes_in_the_query_do_not_change_the_user() {
        let user = user_from_path("https://w.example.com/ssh/bob?path=/srv/www");
        assert_eq!(user, Some("bob"));
        assert_eq!(
            user_from_path("https://w.example.com/?path=/ssh/keys"),
            None
        );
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
