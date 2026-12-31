//! [`Flags`]: the command line.

use std::ffi::OsString;
use std::path::PathBuf;

use clap::{ArgAction, CommandFactory as _, FromArgMatches as _, Parser};

use crate::settings::{Auth, Rex, Server, Settings, Ssh, Ssl};

/// Terminal access in a browser, over HTTP or HTTPS.
///
/// A flag wins over the config file, and the file over environment variables.
/// An on/off flag also takes a value: --force-ssh=false.
#[expect(clippy::doc_markdown, reason = "--help shows backticks as they are")]
#[derive(Debug, Parser)]
#[command(name = "wetty", max_term_width = 100)]
pub struct Flags {
    /// Config file (JSON5) to load
    #[arg(long, value_name = "FILE")]
    pub conf: Option<PathBuf>,

    /// Path to the SSL key
    #[arg(long, value_name = "FILE")]
    ssl_key: Option<String>,
    /// Path to the SSL certificate
    #[arg(long, value_name = "FILE")]
    ssl_cert: Option<String>,

    /// Terminal backend: a local program, SSH, or a local Rex workspace. auto
    /// (the default) runs login when WeTTY is root and the SSH host is
    /// localhost, and SSH otherwise
    #[arg(long, value_parser = ["auto", "pty", "ssh", "rex"])]
    backend: Option<String>,
    /// Private persistent Rex session ownership file
    #[arg(long, value_name = "FILE")]
    rex_ownership_file: Option<String>,
    /// Shell that new Rex tabs and panes run, such as /bin/zsh; each account's
    /// own by default
    #[arg(long, value_name = "SHELL")]
    rex_shell: Option<String>,

    /// Who signs visitors in before the terminal opens: an authenticating
    /// proxy, or nobody (the default for PTY and SSH, which have their own login)
    #[arg(long, value_parser = ["proxy", "disabled"])]
    auth_mode: Option<String>,
    /// Actual proxy peer IP permitted to assert identity. Repeat for more
    #[arg(long, value_name = "IP", num_args = 1.., action = ArgAction::Append)]
    trusted_proxy: Option<Vec<String>>,
    /// Header the proxy names the visitor in, such as Tailscale-User-Login;
    /// Remote-User by default
    #[arg(long, value_name = "HEADER")]
    auth_header: Option<String>,
    /// Absolute visit authentication lifetime in seconds
    #[arg(long, value_name = "SECONDS")]
    auth_session_timeout: Option<f64>,
    /// Let every signed-in user run a custom PTY --command as WeTTY's own account
    #[arg(long, num_args = 0..=1, default_missing_value = "true", value_name = "BOOL")]
    allow_shared_command: Option<bool>,

    /// SSH server host
    #[arg(long, value_name = "HOST")]
    ssh_host: Option<String>,
    /// SSH server port
    #[arg(long, value_name = "PORT")]
    ssh_port: Option<u16>,
    /// SSH user
    #[arg(long, value_name = "USER")]
    ssh_user: Option<String>,
    /// SSH sign-in methods: "password" by default; "publickey,password" for both
    #[arg(long, value_name = "METHODS")]
    ssh_auth: Option<String>,
    /// SSH password (WeTTY signs in with it, so visitors are not asked for one)
    #[arg(long, value_name = "PASSWORD", allow_hyphen_values = true)]
    ssh_pass: Option<String>,
    /// Path to an optional client private key (connection will be password-less
    /// and insecure!)
    #[arg(long, value_name = "FILE")]
    ssh_key: Option<String>,
    /// Alternative ssh configuration file; see "-F" in ssh(1)
    #[arg(long, value_name = "FILE")]
    ssh_config: Option<String>,
    /// Connect through SSH even when running as root
    #[arg(long, num_args = 0..=1, default_missing_value = "true", value_name = "BOOL")]
    force_ssh: Option<bool>,
    /// Path to the known hosts file
    #[arg(long, value_name = "FILE")]
    known_hosts: Option<String>,
    /// Allow the `host` and `port` params in a URL as the SSH destination
    #[arg(long, num_args = 0..=1, default_missing_value = "true", value_name = "BOOL")]
    allow_remote_hosts: Option<bool>,
    /// Allow the `command` and `path` params in a URL as the command and
    /// working directory on the SSH host
    #[arg(long, num_args = 0..=1, default_missing_value = "true", value_name = "BOOL")]
    allow_remote_command: Option<bool>,

    /// Window title
    #[arg(long)]
    title: Option<String>,
    /// Base path to serve WeTTY under
    #[arg(long, short, value_name = "PATH")]
    base: Option<String>,
    /// Port to listen on; 3000 by default
    #[arg(long, short)]
    port: Option<u16>,
    /// Address to listen on; 0.0.0.0 by default
    #[arg(long)]
    host: Option<String>,
    /// Unix socket to listen on instead
    #[arg(long, value_name = "FILE", conflicts_with_all = ["host", "port"])]
    socket: Option<String>,
    /// Command to run in the shell
    #[arg(long, short)]
    command: Option<String>,

    /// Allow any site to embed WeTTY in an iframe. Same origin only by
    /// default; prefer --frame-ancestor to name the sites
    #[arg(long, num_args = 0..=1, default_missing_value = "true", value_name = "BOOL")]
    allow_iframe: Option<bool>,
    /// An origin allowed to embed WeTTY in an iframe, besides its own. Repeat
    /// for more; also accepts FRAMEANCESTORS
    #[arg(long, value_name = "ORIGIN", num_args = 1.., action = ArgAction::Append)]
    frame_ancestor: Option<Vec<String>>,
    /// Trusted browser origin allowed to open a terminal; without one, only
    /// this machine (localhost, 127.0.0.1, [::1] on --port). Repeat for more;
    /// also accepts ALLOWEDORIGINS
    #[arg(long, value_name = "ORIGIN", num_args = 1.., action = ArgAction::Append)]
    allowed_origin: Option<Vec<String>>,
    /// Allow terminal connections that have no Origin header, such as
    /// non-browser clients. Also accepts ALLOWMISSINGORIGIN
    #[arg(long, num_args = 0..=1, default_missing_value = "true", value_name = "BOOL")]
    allow_missing_origin: Option<bool>,

    /// Milliseconds between heartbeat pings sent to the client
    #[arg(long, value_name = "MS")]
    ping_interval: Option<f64>,
    /// Milliseconds to wait for a heartbeat pong before considering the
    /// connection dead. Raise this on high-latency or lossy links
    #[arg(long, value_name = "MS")]
    ping_timeout: Option<f64>,
    /// How the browser reaches its terminal: auto tries a WebSocket, then
    /// falls back to server-sent events. Also accepts TRANSPORT
    #[arg(long, value_parser = ["auto", "websocket", "sse"])]
    transport: Option<String>,

    /// Log level: error, warn, info, http, verbose, debug or silly
    #[arg(long, value_name = "LEVEL")]
    log_level: Option<String>,
}

impl Flags {
    /// Reads `args`, which leave out the program's name. `--help` and
    /// `--version` are errors that print to stdout and exit with 0.
    ///
    /// Also takes the spellings yargs gave the npm CLI: `--sshHost` for
    /// `--ssh-host`, and `--no-force-ssh` for `--force-ssh=false`.
    pub fn from_args(
        args: impl IntoIterator<Item = OsString>,
        version: String,
    ) -> Result<Self, clap::Error> {
        let command = Self::command().version(version).mut_args(|arg| {
            match arg.get_long().filter(|name| name.contains('-')) {
                Some(name) => {
                    let alias = camel_case(name);
                    arg.alias(alias)
                }
                None => arg,
            }
        });
        let switches: Vec<_> = command
            .get_arguments()
            .filter(|arg| arg.get_value_names().is_some_and(|names| names == ["BOOL"]))
            .filter_map(|arg| arg.get_long())
            .map(|name| (format!("--no-{name}"), format!("--{name}=false")))
            .collect();
        let args: Vec<_> = std::iter::once("wetty".into())
            .chain(args.into_iter().map(|arg| {
                switches
                    .iter()
                    .find(|(negated, _)| arg == negated.as_str())
                    .map_or(arg, |(_, off)| off.into())
            }))
            .collect();
        Self::from_arg_matches(&command.try_get_matches_from(args)?)
    }
}

/// `ssh-host` as `sshHost`.
fn camel_case(name: &str) -> String {
    name.split('-')
        .enumerate()
        .map(|(index, word)| match word.split_at_checked(1) {
            Some((first, rest)) if index > 0 => first.to_ascii_uppercase() + rest,
            _ => word.to_owned(),
        })
        .collect()
}

impl From<Flags> for Settings {
    fn from(flags: Flags) -> Self {
        Self {
            ssh: Ssh {
                user: flags.ssh_user,
                host: flags.ssh_host,
                auth: flags.ssh_auth,
                port: flags.ssh_port.map(f64::from),
                pass: flags.ssh_pass,
                key: flags.ssh_key,
                config: flags.ssh_config,
                known_hosts: flags.known_hosts,
                allow_remote_hosts: flags.allow_remote_hosts,
                allow_remote_command: flags.allow_remote_command,
            },
            server: Server {
                base: flags.base,
                port: flags.port.map(f64::from),
                host: flags.host,
                socket: flags.socket,
                title: flags.title,
                allow_iframe: flags.allow_iframe,
                frame_ancestors: flags.frame_ancestor,
                ping_interval: flags.ping_interval,
                ping_timeout: flags.ping_timeout,
                transport: flags.transport,
                allowed_origins: flags.allowed_origin,
                allow_missing_origin: flags.allow_missing_origin,
                backend: flags.backend,
                rex: Rex {
                    ownership_file: flags.rex_ownership_file,
                    shell: flags.rex_shell,
                    user_sockets: None,
                },
                auth: Auth {
                    mode: flags.auth_mode,
                    trusted_proxies: flags.trusted_proxy,
                    header: flags.auth_header,
                    users: None,
                    session_timeout: flags.auth_session_timeout,
                    allow_shared_command: flags.allow_shared_command,
                },
            },
            command: flags.command,
            force_ssh: flags.force_ssh,
            ssl: Ssl {
                key: flags.ssl_key,
                cert: flags.ssl_cert,
            },
            log_level: flags.log_level,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Settings, clap::Error> {
        Flags::from_args(args.iter().map(OsString::from), "1.2.3".into()).map(Settings::from)
    }

    #[test]
    fn list_flags_repeat_and_take_several_values() {
        let settings = parse(&[
            "--allowed-origin",
            "https://a.example",
            "https://b.example",
            "--allowed-origin=https://c.example",
        ])
        .expect("valid flags");
        assert_eq!(
            settings.server.allowed_origins.expect("origins"),
            [
                "https://a.example",
                "https://b.example",
                "https://c.example"
            ]
        );
    }

    #[test]
    fn switches_can_be_turned_off() {
        for (args, value) in [
            (&[][..], None),
            (&["--force-ssh"], Some(true)),
            (&["--force-ssh=false"], Some(false)),
            (&["--force-ssh", "false"], Some(false)),
            (&["--no-force-ssh"], Some(false)),
            (&["--forceSsh"], Some(true)),
        ] {
            assert_eq!(parse(args).expect("valid flags").force_ssh, value);
        }
    }

    #[test]
    fn a_socket_replaces_the_host_and_port() {
        assert!(parse(&["--socket", "/run/wetty.sock"]).is_ok());
        assert!(parse(&["--socket", "/run/wetty.sock", "--port", "1"]).is_err());
        assert!(parse(&["--socket", "/run/wetty.sock", "--host", "::"]).is_err());
    }

    #[test]
    fn camel_case_names_are_taken_too() {
        let settings = parse(&["--sshHost", "a", "--sslKey=key.pem"]).expect("valid flags");
        assert_eq!(settings.ssh.host.as_deref(), Some("a"));
        assert_eq!(settings.ssl.key.as_deref(), Some("key.pem"));
    }

    #[test]
    fn help_and_version_are_not_failures() {
        for flag in ["-h", "--help", "--version"] {
            let message = parse(&[flag]).expect_err("printed instead");
            assert_eq!(message.exit_code(), 0, "{flag}");
        }
        let version = parse(&["--version"]).expect_err("printed instead");
        assert_eq!(version.to_string(), "wetty 1.2.3\n");
    }
}
