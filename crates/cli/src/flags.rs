//! [`Flags`]: the command line.

use std::ffi::OsString;
use std::path::PathBuf;

use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{ArgAction, ArgMatches, Command, CommandFactory as _, FromArgMatches as _, Parser};
use heck::ToLowerCamelCase as _;
use wetty_server::settings::{Auth, Rex, Server, Setting, Settings, Ssh, Ssl};

/// Terminal access in a browser, over HTTP or HTTPS.
///
/// A flag wins over the config file, and the file over environment variables.
/// An on/off flag also takes a value: --force-ssh=false. When a flag that
/// takes one value is repeated, the last one counts.
#[expect(clippy::doc_markdown, reason = "--help shows backticks as they are")]
#[derive(Debug, Parser)]
#[command(name = "wetty", max_term_width = 100, args_override_self = true)]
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
    /// Local program and arguments or remote SSH command
    #[arg(long, short, allow_hyphen_values = true)]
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

    /// Stands in for an unknown flag, and takes its value: left in place, the
    /// value would join the list of the flag before it, such as --allowed-origin
    #[arg(long = UNKNOWN, hide = true, num_args = 0..=1, action = ArgAction::Append)]
    unknown_flag: Vec<OsString>,
    /// Arguments that belong to no flag
    #[arg(hide = true)]
    stray: Vec<OsString>,
    /// What was ignored, for a warning
    #[arg(skip)]
    pub unknown: Vec<Unknown>,
}

/// The hidden flag that replaces unknown ones.
const UNKNOWN: &str = "wetty-unknown-flag";

/// An argument `wetty` doesn't have.
#[derive(Debug, PartialEq, Eq)]
pub struct Unknown {
    /// The flag without its value, which may be a secret.
    pub text: String,
    /// The flag it looks like.
    pub suggestion: Option<String>,
}

impl Flags {
    /// Reads `args`, which leave out the program's name. `--help` and
    /// `--version` are errors that print to stdout and exit with 0.
    ///
    /// Also takes the spellings yargs gave the npm CLI: `--sshHost` for
    /// `--ssh-host`, and `--no-force-ssh` for `--force-ssh=false`. Like yargs,
    /// it ignores arguments it doesn't know, but lists them in `unknown`.
    pub fn from_args(
        args: impl IntoIterator<Item = OsString>,
        version: String,
    ) -> Result<Self, clap::Error> {
        let mut command = Self::command().version(version).mut_args(|arg| {
            match arg.get_long().filter(|name| name.contains('-')) {
                Some(name) => {
                    let alias = name.to_lower_camel_case();
                    arg.alias(alias)
                }
                None => arg,
            }
        });
        let switches: Vec<_> = command
            .get_arguments()
            .filter(|arg| arg.get_value_names().is_some_and(|names| names == ["BOOL"]))
            .filter_map(|arg| arg.get_long())
            .flat_map(|name| {
                [name.to_owned(), name.to_lower_camel_case()]
                    .map(|spelling| (format!("--no-{spelling}"), format!("--{name}=false")))
            })
            .collect();
        let args: Vec<_> = std::iter::once("wetty".into())
            .chain(join_password(args).map(|arg| {
                switches
                    .iter()
                    .find(|(negated, _)| arg == negated.as_str())
                    .map_or(arg, |(_, off)| off.into())
            }))
            .collect();
        let (matches, mut unknown) = parse(&mut command, args)?;
        let mut flags = Self::from_arg_matches(&matches)?;
        unknown.extend(flags.stray.drain(..).map(|_| Unknown {
            text: "a value that belongs to no flag".to_owned(),
            suggestion: None,
        }));
        flags.unknown = unknown;
        Ok(flags)
    }
}

/// Joins `--ssh-pass` and the argument after it with `=`. A password may look
/// like any flag, and this keeps it from being rewritten as one.
fn join_password(args: impl IntoIterator<Item = OsString>) -> impl Iterator<Item = OsString> {
    let mut args = args.into_iter();
    std::iter::from_fn(move || {
        let mut arg = args.next()?;
        if (arg == "--ssh-pass" || arg == "--sshPass")
            && let Some(password) = args.next()
        {
            arg.push("=");
            arg.push(password);
        }
        Some(arg)
    })
}

/// Parses `args`, replacing each unknown flag with [`UNKNOWN`] until there are
/// none. Every round replaces one, so it ends.
fn parse(
    command: &mut Command,
    mut args: Vec<OsString>,
) -> Result<(ArgMatches, Vec<Unknown>), clap::Error> {
    let mut unknown = Vec::new();
    loop {
        let error = match command.try_get_matches_from_mut(&args) {
            Ok(matches) => return Ok((matches, unknown)),
            Err(error) => error,
        };
        let context = |kind| match error.get(kind) {
            Some(ContextValue::String(text)) => Some(text.clone()),
            _ => None,
        };
        let Some((flag, index)) = (error.kind() == ErrorKind::UnknownArgument)
            .then(|| context(ContextKind::InvalidArg))
            .flatten()
            .and_then(|flag| {
                let index = args.iter().position(|arg| is_flag(arg, &flag))?;
                Some((flag, index))
            })
        else {
            return Err(error);
        };
        let arg = args[index].to_string_lossy();
        let others = arg
            .strip_prefix(&flag)
            .filter(|rest| !flag.starts_with("--") && ends_in_known(command, rest));
        args[index] = match (others, arg.split_once('=')) {
            (Some(others), _) => format!("-{others}").into(),
            (None, Some((_, value))) => format!("--{UNKNOWN}={value}").into(),
            (None, None) => format!("--{UNKNOWN}").into(),
        };
        unknown.push(Unknown {
            suggestion: context(ContextKind::SuggestedArg),
            text: flag,
        });
    }
}

/// Whether `rest`, which follows an unknown short flag in the same argument, is
/// more short flags and not its value: the `p8080` of `-xp8080`. Its last letter
/// has to be a flag `wetty` has, and none before it one that takes a value, which
/// would be the letters after it.
fn ends_in_known(command: &Command, rest: &str) -> bool {
    let known = |letter| {
        command
            .get_arguments()
            .find(|arg| arg.get_short() == Some(letter))
    };
    let letters = rest
        .find(|letter: char| !letter.is_ascii_alphabetic())
        .map_or(rest, |end| &rest[..end]);
    let mut backwards = letters.chars().rev();
    backwards.next().and_then(known).is_some()
        && !backwards
            .filter_map(known)
            .any(|arg| arg.get_action().takes_values())
}

/// Whether `arg` is `flag`, perhaps with a value: `--flag=value`, or `-fvalue`
/// for a short one.
fn is_flag(arg: &OsString, flag: &str) -> bool {
    arg.to_str()
        .and_then(|arg| arg.strip_prefix(flag))
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('=') || !flag.starts_with("--"))
}

impl From<Flags> for Settings {
    fn from(flags: Flags) -> Self {
        Self {
            ssh: Ssh {
                user: flags.ssh_user.into(),
                host: flags.ssh_host.into(),
                auth: flags.ssh_auth.into(),
                port: flags.ssh_port.map(f64::from).into(),
                pass: flags.ssh_pass.into(),
                key: flags.ssh_key.into(),
                config: flags.ssh_config.into(),
                known_hosts: flags.known_hosts.into(),
                allow_remote_hosts: flags.allow_remote_hosts.into(),
                allow_remote_command: flags.allow_remote_command.into(),
            },
            server: Server {
                base: flags.base.into(),
                port: flags.port.map(f64::from).into(),
                host: flags.host.into(),
                socket: flags.socket.into(),
                title: flags.title.into(),
                allow_iframe: flags.allow_iframe.into(),
                frame_ancestors: flags.frame_ancestor.into(),
                ping_interval: flags.ping_interval.into(),
                ping_timeout: flags.ping_timeout.into(),
                transport: flags.transport.into(),
                allowed_origins: flags.allowed_origin.into(),
                allow_missing_origin: flags.allow_missing_origin.into(),
                backend: flags.backend.into(),
                rex: Rex {
                    ownership_file: flags.rex_ownership_file.into(),
                    shell: flags.rex_shell.into(),
                    user_sockets: Setting::Unset,
                },
                auth: Auth {
                    mode: flags.auth_mode.into(),
                    trusted_proxies: flags.trusted_proxy.into(),
                    header: flags.auth_header.into(),
                    users: Setting::Unset,
                    session_timeout: flags.auth_session_timeout.into(),
                    allow_shared_command: flags.allow_shared_command.into(),
                },
            },
            command: flags.command.into(),
            force_ssh: flags.force_ssh.into(),
            ssl: Ssl {
                key: flags.ssl_key.into(),
                cert: flags.ssl_cert.into(),
            },
            log_level: flags.log_level.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(args: &[&str]) -> Result<Settings, clap::Error> {
        Flags::from_args(args.iter().map(OsString::from), "1.2.3".into()).map(Settings::from)
    }

    #[test]
    fn list_flags_repeat_and_take_several_values() {
        let settings = settings(&[
            "--allowed-origin",
            "https://a.example",
            "https://b.example",
            "--allowed-origin=https://c.example",
        ])
        .expect("valid flags");
        assert_eq!(
            settings.server.allowed_origins.value().expect("origins"),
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
            (&["--no-forceSsh"], Some(false)),
        ] {
            assert_eq!(
                settings(args).expect("valid flags").force_ssh.value(),
                value
            );
        }
    }

    #[test]
    fn a_local_command_can_start_with_env_options() {
        for flag in ["--command", "-c"] {
            for text in ["-i -C / sh", "--unset TERM sh"] {
                let (settings, unknown) = unknown(&[flag, text, "--port", "1"]);
                assert_eq!(settings.command.value().as_deref(), Some(text));
                assert_eq!(settings.server.port, Setting::Set(1.0));
                assert!(unknown.is_empty());
            }
        }
    }

    #[test]
    fn a_password_that_looks_like_a_flag_is_kept() {
        for flag in ["--ssh-pass", "--sshPass"] {
            for password in ["--no-force-ssh", "--nope", "-x", "--ssh-pass", "a=b", ""] {
                let (settings, unknown) = unknown(&[flag, password, "--nope", "--port", "1"]);
                assert_eq!(settings.ssh.pass.value().as_deref(), Some(password));
                assert_eq!(settings.force_ssh, Setting::Unset);
                assert_eq!(settings.server.port, Setting::Set(1.0));
                assert_eq!(unknown, [("--nope".to_owned(), None)]);
            }
        }
        assert!(settings(&["--ssh-pass"]).is_err());
    }

    #[test]
    fn the_last_of_a_repeated_flag_counts() {
        let flags = |args: &[&str]| {
            Flags::from_args(args.iter().map(OsString::from), "1.2.3".into()).expect("valid flags")
        };
        let conf = flags(&["--conf", "/etc/wetty.json", "--conf", "mine.json"]).conf;
        assert_eq!(conf, Some("mine.json".into()));
        let settings = Settings::from(flags(&[
            "--port",
            "1",
            "-p2",
            "--sshHost=a",
            "--ssh-host=b",
        ]));
        assert_eq!(settings.server.port, Setting::Set(2.0));
        assert_eq!(settings.ssh.host.value().as_deref(), Some("b"));
        for (args, value) in [
            (["--force-ssh", "--no-force-ssh"], false),
            (["--no-force-ssh", "--force-ssh"], true),
        ] {
            assert_eq!(Settings::from(flags(&args)).force_ssh, Setting::Set(value));
        }
    }

    #[test]
    fn a_socket_replaces_the_host_and_port() {
        assert!(settings(&["--socket", "/run/wetty.sock"]).is_ok());
        assert!(settings(&["--socket", "/run/wetty.sock", "--port", "1"]).is_err());
        assert!(settings(&["--socket", "/run/wetty.sock", "--host", "::"]).is_err());
    }

    #[test]
    fn camel_case_names_are_taken_too() {
        let settings = settings(&["--sshHost", "a", "--sslKey=key.pem"]).expect("valid flags");
        assert_eq!(settings.ssh.host.value().as_deref(), Some("a"));
        assert_eq!(settings.ssl.key.value().as_deref(), Some("key.pem"));
    }

    #[test]
    fn help_and_version_are_not_failures() {
        for flag in ["-h", "--help", "--version"] {
            let message = settings(&[flag]).expect_err("printed instead");
            assert_eq!(message.exit_code(), 0, "{flag}");
        }
        for args in [&["-xh"][..], &["-xhp", "8080"], &["-xhp8080"]] {
            let message = settings(args).expect_err("printed instead");
            assert_eq!(message.kind(), ErrorKind::DisplayHelp, "{args:?}");
        }
        let version = settings(&["--version"]).expect_err("printed instead");
        assert_eq!(version.to_string(), "wetty 1.2.3\n");
    }

    fn unknown(args: &[&str]) -> (Settings, Vec<(String, Option<String>)>) {
        let mut flags =
            Flags::from_args(args.iter().map(OsString::from), "1.2.3".into()).expect("ignored");
        let unknown = std::mem::take(&mut flags.unknown)
            .into_iter()
            .map(|unknown| (unknown.text, unknown.suggestion))
            .collect();
        (flags.into(), unknown)
    }

    #[test]
    fn unknown_flags_are_ignored_and_listed() {
        let (settings, unknown) = unknown(&[
            "--ssh-hst",
            "typo",
            "-x",
            "--port",
            "8080",
            "--nope=1",
            "--nope",
        ]);
        assert_eq!(settings.server.port, Setting::Set(8080.0));
        assert_eq!(settings.ssh.host, Setting::Unset);
        assert_eq!(
            unknown,
            [
                ("--ssh-hst".to_owned(), Some("--ssh-host".to_owned())),
                ("-x".to_owned(), None),
                ("--nope".to_owned(), None),
                ("--nope".to_owned(), None),
            ]
        );
    }

    #[test]
    fn an_unknown_short_flag_leaves_the_known_one_bundled_with_it() {
        for (args, port, names) in [
            (&["-xp", "8080"][..], Some(8080.0), &["-x"][..]),
            (&["-xp8080"], Some(8080.0), &["-x"]),
            (&["-xp=8080"], Some(8080.0), &["-x"]),
            (&["-xyp", "8080"], Some(8080.0), &["-x", "-y"]),
            (&["-x8080"], None, &["-x"]),
            (&["-xpc8080"], None, &["-x"]),
            (&["-x=p8080"], None, &["-x"]),
        ] {
            let (settings, unknown) = unknown(args);
            assert_eq!(settings.server.port.value(), port, "{args:?}");
            assert_eq!(settings.command, Setting::Unset, "{args:?}");
            let listed: Vec<_> = unknown.iter().map(|(name, _)| name.as_str()).collect();
            assert_eq!(listed, names, "{args:?}");
        }
    }

    #[test]
    fn an_unknown_flags_value_never_becomes_a_trusted_origin() {
        for args in [
            &[
                "--allowed-origin",
                "https://a.example",
                "--other-origin",
                "https://evil.example",
            ][..],
            &[
                "--allowed-origin",
                "https://a.example",
                "--other-origin=https://evil.example",
            ],
        ] {
            let (settings, unknown) = unknown(args);
            assert_eq!(
                settings.server.allowed_origins.value().expect("origins"),
                ["https://a.example"]
            );
            assert_eq!(unknown.len(), 1, "{unknown:?}");
        }
    }

    #[test]
    fn a_stray_value_is_ignored_without_repeating_it() {
        let (settings, unknown) = unknown(&["hunter2", "--port", "1"]);
        assert_eq!(settings.server.port, Setting::Set(1.0));
        assert_eq!(unknown.len(), 1);
        assert!(!unknown[0].0.contains("hunter2"));
    }

    #[test]
    fn a_known_flag_with_a_bad_value_is_still_refused() {
        assert!(settings(&["--nope", "--port", "abc"]).is_err());
    }
}
