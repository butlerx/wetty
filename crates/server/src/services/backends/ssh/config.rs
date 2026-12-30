//! What an `ssh` command line and OpenSSH configuration files mean for one host.

use std::io::{BufReader, Read};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use russh::Preferred;
use ssh2_config::{
    AddressFamily, CanonicalizeHostname, HostParams, HostQuery, MatchCriterion, ParseRule,
    PubkeyAuthentication, SshConfig, StrictHostKeyChecking,
};

use super::auth::Method;
use super::host_keys::HostKeyPolicy;
use super::{BackendError, SshBackendError, algorithms, configured_path, methods, patterns};
use crate::{config::CommandConfig, services::commands};

pub(super) const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_CONFIG_BYTES: usize = 4 * 1024 * 1024;
const MAX_INCLUDE_DEPTH: usize = 16;
const MAX_INCLUDE_FILES: usize = 128;
const MAX_GLOB_ENTRIES: usize = 4096;
/// How long to wait for a server to accept a connection and prove who it is.
/// The visitor can leave sooner.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(120);
/// OpenSSH's `NumberOfPasswordPrompts`.
const PASSWORD_PROMPTS: usize = 3;
/// The keys OpenSSH offers when nothing names one.
const DEFAULT_IDENTITIES: [&str; 5] = [
    "~/.ssh/id_rsa",
    "~/.ssh/id_ecdsa",
    "~/.ssh/id_ecdsa_sk",
    "~/.ssh/id_ed25519",
    "~/.ssh/id_ed25519_sk",
];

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

/// The account and host a browser's page asks for.
struct Target {
    alias: String,
    /// The user in `user@host`, and whether the browser supplied it.
    user: Option<(String, bool)>,
    port: Option<String>,
    /// The browser chose the host.
    from_page: bool,
}

fn target(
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
/// Refuses an invalid destination, and an account the visitor may not use.
pub(super) fn user(
    config: &CommandConfig,
    connection: &commands::Connection,
) -> Result<Option<String>, BackendError> {
    let target = target(config, connection)?;
    let matched = connection
        .verified_username()
        .map(|_| {
            Files::load(config.ssh.config.as_deref())
                .map(|files| files.query(&target.alias, None, None, MatchExec::Run))
        })
        .transpose()?;
    let user = select_user(config, connection, matched.as_ref(), &target)?;
    if let Some(user) = &user {
        check_user(&target.alias, user)?;
    }
    Ok(user)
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
        Some(value) => value
            .parse()
            .map_err(|source| SshBackendError::InvalidPort {
                value: value.clone(),
                source,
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
    let resolved = files.settle(&line, exec)?;
    Ok((files, resolved))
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
) -> Result<Option<String>, SshBackendError> {
    let server_credentials = config.ssh.holds_credentials()
        || matched.is_some_and(|params| {
            names_credentials(params) || finds_usual_key(&config.ssh.auth, params)
        });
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

/// The configuration files that apply: the one the operator named (`ssh -F`),
/// or the account's and then the system's.
pub(super) struct Files(SshConfig);

impl Files {
    pub(super) fn load(named: Option<&str>) -> Result<Self, BackendError> {
        let mut limits = Limits::default();
        let contents = match named {
            Some(value) if discards(value)? => String::new(),
            Some(value) => preflight(&configured_path(value)?, &mut Vec::new(), &mut limits)?,
            None => default_files()
                .into_iter()
                .filter(|path| std::fs::File::open(path).is_ok())
                .map(|path| {
                    preflight(&path, &mut Vec::new(), &mut limits)?;
                    Ok(format!("Include \"{}\"\n", path.display()))
                })
                .collect::<Result<String, BackendError>>()?,
        };
        parse(&contents, Path::new(named.unwrap_or("ssh_config"))).map(Self)
    }

    fn query(
        &self,
        alias: &str,
        user: Option<&str>,
        command: Option<&str>,
        exec: MatchExec,
    ) -> HostParams {
        let mut query = HostQuery::new(alias);
        if let Some(user) = user {
            query = query.user(user);
        }
        if let Some(local) = local_user() {
            query = query.local_user(local);
        }
        let command = command.map(str::to_owned);
        self.0
            .clone()
            .match_hook(move |context| match context.criterion {
                MatchCriterion::Exec(line) if exec == MatchExec::Run => {
                    let names = Names {
                        alias: context.original_host,
                        host: context.host,
                        port: 22,
                        user: context.user.unwrap_or_default(),
                        key: context.host,
                    };
                    let line = names.expand(line).ok()?;
                    Some(run_match_exec(&line))
                }
                MatchCriterion::Command(pattern) => Some(match &command {
                    Some(command) => patterns::list_matches(pattern, command),
                    None => pattern.is_empty(),
                }),
                MatchCriterion::SessionType(pattern) => Some(patterns::list_matches(
                    pattern,
                    if command.is_some() { "exec" } else { "shell" },
                )),
                // There is no `ssh -P <tag>` here.
                MatchCriterion::Tagged(pattern) => Some(pattern.is_empty()),
                _ => None,
            })
            .query_with(&query)
    }

    /// What the command line and the files say about one host.
    pub(super) fn settle(
        &self,
        line: &CommandLine<'_>,
        exec: MatchExec,
    ) -> Result<Resolved, BackendError> {
        let alias = line.alias;
        let params = self.query(alias, line.user, line.command, exec);
        refuse_unsafe(&params)?;
        let user = line
            .user
            .map(str::to_owned)
            .or_else(|| params.user.clone())
            .or_else(local_user)
            .ok_or_else(|| SshBackendError::InvalidDestination {
                host: alias.to_owned(),
                user: String::new(),
            })?;
        check_user(alias, &user)?;
        let effective_host = match &params.host_name {
            Some(name) => host(&name.replace("%h", alias).replace("%%", "%"))?,
            None => alias.to_owned(),
        };
        let port = line.port.or(params.port).unwrap_or(22);
        if port == 0 {
            return Err(SshBackendError::ZeroPort.into());
        }
        let names = Names {
            alias,
            host: &effective_host,
            port,
            user: &user,
            key: params.host_key_alias.as_deref().unwrap_or(&effective_host),
        };
        let (known_hosts, policy) = host_key_options(line.known_hosts, &params, &names)?;
        let system_known_hosts = params
            .global_known_hosts_file
            .clone()
            .unwrap_or_else(|| {
                vec![
                    "/etc/ssh/ssh_known_hosts".to_owned(),
                    "/etc/ssh/ssh_known_hosts2".to_owned(),
                ]
            })
            .iter()
            .map(|path| names.path(path))
            .collect::<Result<_, _>>()?;
        let identities = identities(line.key, &params, &names)?;
        let certificates = params
            .certificate_file
            .iter()
            .flatten()
            .filter(|path| !path.as_os_str().eq_ignore_ascii_case("none"))
            .map(|path| names.path(&path.to_string_lossy()))
            .collect::<Result<_, _>>()?;
        let agent = match params.identity_agent.as_deref() {
            None | Some("SSH_AUTH_SOCK") => Agent::Environment,
            Some(value) if value.eq_ignore_ascii_case("none") => Agent::Disabled,
            Some(value) => {
                // `$NAME` alone is the older way to name a variable.
                let value = value
                    .strip_prefix('$')
                    .filter(|name| !name.starts_with('{'))
                    .map_or_else(|| value.to_owned(), |name| format!("${{{name}}}"));
                Agent::Socket(names.path(&value)?)
            }
        };
        let is_none = |value: &String| value.eq_ignore_ascii_case("none");
        let proxy = match (&params.proxy_command, &params.proxy_jump) {
            (Some(command), _) if !is_none(command) => Proxy::Command(names.expand(command)?),
            (None, Some(jumps)) if !jumps.iter().any(is_none) => Proxy::Jump(jumps.clone()),
            _ => Proxy::Direct,
        };
        let command = params
            .remote_command
            .as_ref()
            .filter(|command| !is_none(command))
            .map(|command| names.expand(command))
            .transpose()?;
        Ok(Resolved {
            methods: allowed_methods(line.auth, &params)?,
            password_prompts: params
                .number_of_password_prompts
                .unwrap_or(PASSWORD_PROMPTS),
            known_hosts,
            system_known_hosts,
            host_key_alias: params.host_key_alias.clone(),
            policy,
            identities,
            certificates,
            agent,
            identities_only: params.identities_only.unwrap_or(false),
            proxy,
            connect_timeout: params
                .connect_timeout
                .filter(|timeout| !timeout.is_zero())
                .unwrap_or(CONNECT_TIMEOUT),
            address_family: params.address_family,
            environment: environment(&params),
            command,
            preferred: algorithms::preferred(&params),
            host: effective_host,
            port,
            user,
        })
    }

    /// Settings for this host that have no effect here, for the operator to know.
    pub(super) fn ignored(&self, alias: &str) -> Vec<String> {
        let params = self.query(alias, None, None, MatchExec::Skip);
        let on = |value: Option<bool>| value == Some(true);
        [
            ("BindAddress", params.bind_address.is_some()),
            ("BindInterface", params.bind_interface.is_some()),
            ("DynamicForward", !params.dynamic_forward.is_empty()),
            (
                "ForwardAgent",
                params
                    .forward_agent
                    .as_ref()
                    .is_some_and(|value| value.to_string() != "no"),
            ),
            ("ForwardX11", on(params.forward_x11)),
            ("GSSAPIAuthentication", on(params.gssapi_authentication)),
            (
                "HostbasedAuthentication",
                on(params.hostbased_authentication),
            ),
            ("LocalCommand", on(params.permit_local_command)),
            ("LocalForward", !params.local_forward.is_empty()),
            ("PKCS11Provider", params.pkcs11_provider.is_some()),
            ("RemoteForward", !params.remote_forward.is_empty()),
        ]
        .into_iter()
        .filter(|(_, set)| *set)
        .map(|(name, _)| name.to_owned())
        .chain(params.unsupported_fields.into_keys())
        .chain(params.ignored_fields.into_keys())
        .collect()
    }
}

/// `ssh`'s own files, for when the operator names none.
fn default_files() -> Vec<PathBuf> {
    // Tests must not depend on the files of whoever runs them.
    if cfg!(test) {
        return Vec::new();
    }
    configured_path("~/.ssh/config")
        .into_iter()
        .chain([PathBuf::from("/etc/ssh/ssh_config")])
        .collect()
}

/// The name of the account `WeTTY` runs as.
fn local_user() -> Option<String> {
    ["USER", "LOGNAME", "USERNAME"]
        .iter()
        .find_map(|name| std::env::var(name).ok())
        .filter(|user| !user.is_empty())
        .or_else(account_name)
}

/// Services and containers often run without `USER`.
#[cfg(unix)]
fn account_name() -> Option<String> {
    users::get_current_username()?.into_string().ok()
}

#[cfg(not(unix))]
fn account_name() -> Option<String> {
    None
}

fn run_match_exec(command: &str) -> bool {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_owned());
    std::process::Command::new(shell)
        .args(["-c", command])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .inspect_err(|error| tracing::warn!(%error, "couldn't run a Match exec command"))
        .is_ok_and(|status| status.success())
}

/// Refuses settings that decide where the connection goes or whom to trust,
/// when ignoring them would silently do something else.
fn refuse_unsafe(params: &HostParams) -> Result<(), SshBackendError> {
    if let Some(reason) = &params.refuse_connection {
        return Err(SshBackendError::RefusedByConfig {
            reason: reason.clone(),
        });
    }
    [
        (
            "CanonicalizeHostname",
            params
                .canonicalize_hostname
                .as_ref()
                .is_some_and(|value| !matches!(value, CanonicalizeHostname::No)),
        ),
        ("KnownHostsCommand", params.known_hosts_command.is_some()),
        ("ProxyUseFdpass", params.proxy_use_fdpass == Some(true)),
        ("RevokedHostKeys", params.revoked_host_keys.is_some()),
    ]
    .into_iter()
    .find(|(_, set)| *set)
    .map_or(Ok(()), |(directive, _)| {
        Err(SshBackendError::UnsupportedConfigDirective { directive })
    })
}

fn allowed_methods(auth: Option<&str>, params: &HostParams) -> Result<Vec<Method>, BackendError> {
    let chosen = methods(
        auth.or(params.preferred_authentications.as_deref())
            .unwrap_or("none"),
    )?;
    let asks = params.batch_mode != Some(true);
    Ok(chosen
        .into_iter()
        .filter(|method| match method {
            Method::PublicKey => {
                !matches!(params.pubkey_authentication, Some(PubkeyAuthentication::No))
            }
            Method::KeyboardInteractive => {
                asks && params.kbd_interactive_authentication != Some(false)
            }
            Method::Password => asks && params.password_authentication != Some(false),
        })
        .collect())
}

/// The keys to offer: the operator's, then the files', or else the usual ones.
fn identities(
    key: Option<&str>,
    params: &HostParams,
    names: &Names<'_>,
) -> Result<Vec<Identity>, BackendError> {
    let from = |source| move |path| Identity { path, source };
    if key.is_none() && params.identity_file.is_none() {
        return DEFAULT_IDENTITIES
            .iter()
            .map(|path| configured_path(path).map(from(Source::Usual)))
            .collect();
    }
    let from_files = params
        .identity_file
        .iter()
        .flatten()
        .filter(|path| !path.as_os_str().eq_ignore_ascii_case("none"))
        .map(|path| names.path(&path.to_string_lossy()).map(from(Source::Files)));
    key.map(|key| configured_path(key).map(from(Source::Operator)))
        .into_iter()
        .chain(from_files)
        .collect()
}

/// The variables `SendEnv` and `SetEnv` pass on to the remote shell.
fn environment(params: &HostParams) -> Vec<(String, String)> {
    let fixed = params.set_env.iter().flat_map(|set| set.0.iter().cloned());
    let passed_on = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(name, _)| {
            params
                .send_env
                .iter()
                .any(|pattern| patterns::matches(pattern, name))
        });
    passed_on.chain(fixed).collect()
}

/// What the `%` tokens in a setting stand for.
struct Names<'a> {
    alias: &'a str,
    host: &'a str,
    port: u16,
    user: &'a str,
    key: &'a str,
}

impl Names<'_> {
    fn expand(&self, value: &str) -> Result<String, BackendError> {
        let mut result = String::new();
        let mut chars = value.chars();
        while let Some(c) = chars.next() {
            if c != '%' {
                result.push(c);
                continue;
            }
            match chars.next() {
                Some('%') => result.push('%'),
                Some('h') => result.push_str(self.host),
                Some('k') => result.push_str(self.key),
                Some('n') => result.push_str(self.alias),
                Some('p') => result.push_str(&self.port.to_string()),
                Some('r') => result.push_str(self.user),
                Some('u') => result.push_str(&local_user().unwrap_or_default()),
                Some('d') => result.push_str(&configured_path("~")?.to_string_lossy()),
                token => {
                    return Err(SshBackendError::UnsupportedConfigPathToken {
                        value: value.to_owned(),
                        token,
                    }
                    .into());
                }
            }
        }
        Ok(result)
    }

    /// Expands tokens, `${VARIABLES}` and `~` in a file name.
    fn path(&self, value: &str) -> Result<PathBuf, BackendError> {
        let value = expand_variables(&self.expand(value)?)?;
        if value.starts_with('~') && value != "~" && !value.starts_with("~/") {
            return Err(SshBackendError::OtherHome { value }.into());
        }
        configured_path(&value)
    }
}

fn expand_variables(value: &str) -> Result<String, BackendError> {
    let mut result = String::new();
    let mut rest = value;
    while let Some((before, after)) = rest.split_once("${") {
        let missing = || SshBackendError::MissingVariable {
            value: value.to_owned(),
        };
        let (name, after) = after.split_once('}').ok_or_else(missing)?;
        result.push_str(before);
        result.push_str(&std::env::var(name).map_err(|_| missing())?);
        rest = after;
    }
    Ok(result + rest)
}

pub(super) fn host(value: &str) -> Result<String, BackendError> {
    let host = if value.starts_with('[') || value.ends_with(']') {
        value
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .filter(|host| host.parse::<std::net::Ipv6Addr>().is_ok())
            .ok_or_else(|| SshBackendError::InvalidBracketedHost {
                host: value.to_owned(),
            })?
    } else {
        value
    };
    if host.is_empty()
        || host.chars().any(|c| c.is_whitespace() || c.is_control())
        || host.contains(['/', '\\', '[', ']', '?', '#'])
        || (host.contains(':') && host.parse::<std::net::Ipv6Addr>().is_err())
    {
        return Err(SshBackendError::InvalidDestination {
            host: host.to_owned(),
            user: String::new(),
        }
        .into());
    }
    Ok(host.to_owned())
}

pub(super) fn check_user(host: &str, user: &str) -> Result<(), BackendError> {
    if user.is_empty() || user.chars().any(char::is_control) {
        return Err(SshBackendError::InvalidDestination {
            host: host.to_owned(),
            user: user.to_owned(),
        }
        .into());
    }
    Ok(())
}

/// Where host keys are recorded, and what to do about one that isn't there.
///
/// `ssh.knownHosts` wins over the files. Naming a file means the operator
/// filled it in, so other hosts are refused; `/dev/null` turns checking off.
/// When nothing says otherwise, a host's first key is remembered.
fn host_key_options(
    explicit: Option<&str>,
    params: &HostParams,
    names: &Names<'_>,
) -> Result<(Vec<PathBuf>, HostKeyPolicy), BackendError> {
    let (files, checking) = match explicit {
        Some(path) if discards(path)? => return Ok((Vec::new(), HostKeyPolicy::Off)),
        Some(path) => (vec![path.to_owned()], Some(StrictHostKeyChecking::Yes)),
        None => (
            params.user_known_hosts_file.clone().unwrap_or_else(|| {
                vec![
                    "~/.ssh/known_hosts".to_owned(),
                    "~/.ssh/known_hosts2".to_owned(),
                ]
            }),
            params.strict_host_key_checking,
        ),
    };
    let policy = match checking {
        Some(StrictHostKeyChecking::No) => return Ok((Vec::new(), HostKeyPolicy::Off)),
        Some(StrictHostKeyChecking::Yes) => HostKeyPolicy::Strict,
        // `ask` would put the question to whoever opened the page, who has no
        // way to check the answer.
        _ => HostKeyPolicy::AcceptNew,
    };
    let kept = files
        .iter()
        .map(|value| names.path(value))
        .filter(|path| {
            !path
                .as_ref()
                .is_ok_and(|path| discards(&path.to_string_lossy()).unwrap_or(false))
        })
        .collect::<Result<Vec<_>, _>>()?;
    match (kept.is_empty(), policy) {
        (true, HostKeyPolicy::AcceptNew) => Ok((kept, HostKeyPolicy::Off)),
        _ => Ok((kept, policy)),
    }
}

/// Whether a file setting names nothing: `none` or `/dev/null`.
fn discards(value: &str) -> Result<bool, BackendError> {
    let null = Path::new("/dev/null");
    let path = configured_path(value)?;
    Ok(value.eq_ignore_ascii_case("none")
        || path == null
        || path.canonicalize().is_ok_and(|path| path == null))
}

/// Read only regular, bounded files. The opened descriptor is checked too, so a
/// replaced path cannot make our own reads block on a FIFO.
pub(super) fn read_file(path: &Path, kind: &'static str) -> Result<String, SshBackendError> {
    let metadata = path
        .metadata()
        .map_err(|source| SshBackendError::FileInspect {
            path: path.to_owned(),
            source,
        })?;
    if !metadata.is_file() {
        return Err(SshBackendError::NotRegularFile {
            kind,
            path: path.to_owned(),
        });
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err(SshBackendError::FileTooLarge {
            kind,
            path: path.to_owned(),
            limit: MAX_FILE_BYTES,
        });
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options
        .open(path)
        .map_err(|source| SshBackendError::FileRead {
            path: path.to_owned(),
            source,
        })?;
    if !file
        .metadata()
        .map_err(|source| SshBackendError::FileInspect {
            path: path.to_owned(),
            source,
        })?
        .is_file()
    {
        return Err(SshBackendError::NotRegularFile {
            kind,
            path: path.to_owned(),
        });
    }
    let mut contents = String::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_string(&mut contents)
        .map_err(|source| SshBackendError::FileRead {
            path: path.to_owned(),
            source,
        })?;
    if contents.len() as u64 > MAX_FILE_BYTES {
        return Err(SshBackendError::FileTooLarge {
            kind,
            path: path.to_owned(),
            limit: MAX_FILE_BYTES,
        });
    }
    Ok(contents)
}

fn parse(contents: &str, path: &Path) -> Result<SshConfig, BackendError> {
    let mut parser = SshConfig::default();
    if let Some(home) = std::env::home_dir() {
        parser = parser.home_dir(home);
    }
    parser
        .parse(
            &mut BufReader::new(contents.as_bytes()),
            ParseRule::ALLOW_UNKNOWN_FIELDS,
        )
        .map_err(|source| {
            SshBackendError::ConfigParse {
                path: path.to_owned(),
                source: Box::new(source),
            }
            .into()
        })
}

#[derive(Default)]
struct Limits {
    files: usize,
    bytes: usize,
}

/// Reads a file and everything it includes, so that the parser, which has no
/// limits of its own, is only given a tree of bounded regular files.
fn preflight(
    path: &Path,
    stack: &mut Vec<PathBuf>,
    limits: &mut Limits,
) -> Result<String, BackendError> {
    limits.files += 1;
    if stack.len() >= MAX_INCLUDE_DEPTH || limits.files > MAX_INCLUDE_FILES {
        return Err(SshBackendError::ConfigLimit {
            path: path.to_owned(),
        }
        .into());
    }
    let contents = read_file(path, "config").map_err(|error| match error {
        SshBackendError::FileRead { path, source }
        | SshBackendError::FileInspect { path, source } => {
            SshBackendError::ConfigRead { path, source }
        }
        error => error,
    })?;
    limits.bytes += contents.len();
    if limits.bytes > MAX_CONFIG_BYTES {
        return Err(SshBackendError::ConfigLimit {
            path: path.to_owned(),
        }
        .into());
    }
    let canonical = path
        .canonicalize()
        .map_err(|source| SshBackendError::ConfigRead {
            path: path.to_owned(),
            source,
        })?;
    if stack.contains(&canonical) {
        return Err(SshBackendError::ConfigParse {
            path: path.to_owned(),
            source: Box::new(ssh2_config::SshParserError::IncludeCycle(canonical)),
        }
        .into());
    }
    stack.push(canonical);
    for line in contents.lines() {
        let Some((keyword, args)) = line
            .trim()
            .split_once(|c: char| c == '=' || c.is_whitespace())
        else {
            continue; // The parser supplies its concrete syntax error.
        };
        if !keyword.eq_ignore_ascii_case("include") {
            continue;
        }
        // Reuse the vendor's path tokenizer (including quotes and comments),
        // without permitting it to open any files during this preflight.
        let paths = parse(&format!("IdentityFile {args}\n"), path)?
            .query("*")
            .identity_file
            .unwrap_or_default();
        for pattern in paths {
            let mut pattern = configured_path(&pattern.to_string_lossy())?;
            if !pattern.is_absolute() {
                pattern = configured_path("~/.ssh")?.join(pattern);
            }
            for included in expand_glob(&pattern)? {
                preflight(&included, stack, limits)?;
            }
        }
    }
    stack.pop();
    Ok(contents)
}

// Mirror glob's component matching for a bounded preflight. The parser still
// owns Include ordering/scoping. The trusted operator must not change the
// include tree between preflight and the parser's reads.
fn expand_glob(pattern: &Path) -> Result<Vec<PathBuf>, BackendError> {
    let mut candidates = vec![PathBuf::new()];
    let mut entries = 0;
    for component in pattern.components() {
        let Component::Normal(name) = component else {
            for candidate in &mut candidates {
                candidate.push(component.as_os_str());
            }
            continue;
        };
        let name = name.to_string_lossy();
        let mut next = Vec::new();
        if name == "**" {
            for directory in candidates {
                recursive_directories(&directory, &mut next, &mut entries, 0)?;
            }
            next.sort();
        } else if name.contains(['*', '?', '[']) {
            for directory in candidates {
                if !directory.is_dir() {
                    continue;
                }
                let reader = std::fs::read_dir(&directory).map_err(|source| {
                    SshBackendError::ConfigRead {
                        path: directory.clone(),
                        source,
                    }
                })?;
                for entry in reader {
                    entries += 1;
                    if entries > MAX_GLOB_ENTRIES {
                        return Err(SshBackendError::ConfigLimit {
                            path: pattern.to_owned(),
                        }
                        .into());
                    }
                    let entry = entry.map_err(|source| SshBackendError::ConfigRead {
                        path: directory.clone(),
                        source,
                    })?;
                    let filename = entry.file_name();
                    if glob_matches(&name, &filename.to_string_lossy()) {
                        next.push(entry.path());
                    }
                }
            }
            next.sort();
        } else {
            for candidate in candidates {
                let path = candidate.join(component.as_os_str());
                match path.try_exists() {
                    Ok(true) => next.push(path),
                    Ok(false) => {} // Unmatched Include patterns are optional.
                    Err(source) => return Err(SshBackendError::ConfigRead { path, source }.into()),
                }
            }
        }
        candidates = next;
    }
    Ok(candidates)
}

fn recursive_directories(
    directory: &Path,
    result: &mut Vec<PathBuf>,
    entries: &mut usize,
    depth: usize,
) -> Result<(), BackendError> {
    if depth >= MAX_INCLUDE_DEPTH {
        return Err(SshBackendError::ConfigLimit {
            path: directory.to_owned(),
        }
        .into());
    }
    if !directory.is_dir() {
        return Ok(());
    }
    result.push(directory.to_owned());
    let reader = std::fs::read_dir(directory).map_err(|source| SshBackendError::ConfigRead {
        path: directory.to_owned(),
        source,
    })?;
    for entry in reader {
        *entries += 1;
        if *entries > MAX_GLOB_ENTRIES {
            return Err(SshBackendError::ConfigLimit {
                path: directory.to_owned(),
            }
            .into());
        }
        let entry = entry.map_err(|source| SshBackendError::ConfigRead {
            path: directory.to_owned(),
            source,
        })?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let kind = entry
            .file_type()
            .map_err(|source| SshBackendError::ConfigRead {
                path: path.clone(),
                source,
            })?;
        if kind.is_symlink() {
            return Err(SshBackendError::UnsupportedConfigPolicy {
                directive: "Include".into(),
                value: "recursive directory symlink".into(),
            }
            .into());
        }
        recursive_directories(&path, result, entries, depth + 1)?;
    }
    Ok(())
}

fn glob_matches(pattern: &str, value: &str) -> bool {
    fn matches(
        pattern: &[char],
        value: &[char],
        memo: &mut std::collections::HashMap<(usize, usize), bool>,
    ) -> bool {
        let key = (pattern.len(), value.len());
        if let Some(result) = memo.get(&key) {
            return *result;
        }
        let result = match pattern.first() {
            None => value.is_empty(),
            Some('*') => {
                matches(&pattern[1..], value, memo)
                    || (!value.is_empty() && matches(pattern, &value[1..], memo))
            }
            Some('?') => !value.is_empty() && matches(&pattern[1..], &value[1..], memo),
            Some('[') => {
                // A leading ']' is literal inside a class. Glob supports both
                // [abc]/[a-z] and negated [!abc] classes.
                let start = if pattern.get(1) == Some(&'!') { 2 } else { 1 };
                let end = pattern
                    .iter()
                    .enumerate()
                    .skip(start + usize::from(pattern.get(start) == Some(&']')))
                    .find(|(_, c)| **c == ']')
                    .map(|(index, _)| index);
                if let (Some(end), Some(character)) = (end, value.first()) {
                    let mut member = false;
                    let mut index = start;
                    while index < end {
                        if index + 2 < end && pattern[index + 1] == '-' {
                            member |=
                                pattern[index] <= *character && *character <= pattern[index + 2];
                            index += 3;
                        } else {
                            member |= pattern[index] == *character;
                            index += 1;
                        }
                    }
                    (member != (start == 2)) && matches(&pattern[end + 1..], &value[1..], memo)
                } else {
                    false
                }
            }
            Some(character) => {
                value.first() == Some(character) && matches(&pattern[1..], &value[1..], memo)
            }
        };
        memo.insert(key, result);
        result
    }
    matches(
        &pattern.chars().collect::<Vec<_>>(),
        &value.chars().collect::<Vec<_>>(),
        &mut std::collections::HashMap::new(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SshConfig as BackendConfig;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "wetty-config-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&path).expect("unique fixture directory");
            Self(path)
        }
        fn file(&self, name: &str, contents: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, contents).expect("fixture file");
            path
        }
        fn config(&self, contents: &str) -> CommandConfig {
            let path = self.file("config", contents);
            let mut config = base();
            config.ssh.config = Some(path.to_string_lossy().into_owned());
            config
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn base() -> CommandConfig {
        CommandConfig {
            ssh: BackendConfig {
                user: None,
                host: "alias".into(),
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
    fn attempt(config: &CommandConfig, user: &str) -> Result<Resolved, BackendError> {
        let connection = commands::Connection::default();
        resolve(config, &connection, user, None, MatchExec::Skip).map(|(_, resolved)| resolved)
    }
    fn resolved(config: &CommandConfig) -> Resolved {
        attempt(config, "alice").expect("resolved config")
    }
    /// What the files alone say, as for a jump host.
    fn from_files(config: &CommandConfig, alias: &str) -> Resolved {
        let line = CommandLine {
            alias,
            ..CommandLine::default()
        };
        Files::load(config.ssh.config.as_deref())
            .and_then(|files| files.settle(&line, MatchExec::Skip))
            .expect("settled")
    }
    fn paths(resolved: &Resolved) -> Vec<&Path> {
        resolved
            .identities
            .iter()
            .map(|identity| identity.path.as_path())
            .collect()
    }

    #[test]
    fn original_alias_wildcards_negation_and_first_values() {
        let fixture = Fixture::new();
        let config = fixture.config("User global\nHost a* !avoid\n HostName real.example\n User ignored\n Port 2022\nHost real.example\n Port 9999\nHost *\n Port 2200\n");
        let options = from_files(&config, "alias");
        assert_eq!(options.user, "global");
        assert_eq!(options.host, "real.example");
        assert_eq!(options.port, 2022);
        let options = from_files(&config, "avoid");
        assert_eq!(options.host, "avoid");
        assert_eq!(options.port, 2200);
    }

    #[test]
    fn repeated_identity_files_and_includes_keep_order_and_scope() {
        let fixture = Fixture::new();
        fixture.file(
            "01.conf",
            "Host alias\n User deploy\n IdentityFile /keys/first\n IdentityFile /keys/second\n",
        );
        fixture.file(
            "02.conf",
            "Host alias\n Port 2022\n IdentityFile /keys/third\n",
        );
        let mut config = fixture.config(&format!(
            "Include \"{}/*.conf\"\nHost alias\n User fallback\n IdentityFile /keys/fourth\n",
            fixture.0.display()
        ));
        config.ssh.key = Some("/keys/explicit".into());
        let options = resolved(&config);
        assert_eq!(
            paths(&options),
            [
                "/keys/explicit",
                "/keys/first",
                "/keys/second",
                "/keys/third",
                "/keys/fourth"
            ]
            .map(Path::new)
        );
        assert_eq!(options.identities[0].source, Source::Operator);
        assert_eq!(options.identities[1].source, Source::Files);
        let options = from_files(&config, "alias");
        assert_eq!((options.user.as_str(), options.port), ("deploy", 2022));
        let config = fixture.config(&format!(
            "Host other\n Include {}/*.conf\nHost alias\n User local\n",
            fixture.0.display()
        ));
        assert_eq!(from_files(&config, "alias").user, "local");
    }

    #[test]
    fn wettys_settings_win_over_the_files_as_a_command_line_does() {
        let fixture = Fixture::new();
        let mut config = fixture.config("Host alias\n Port 2022\n PreferredAuthentications publickey\n UserKnownHostsFile /pins/one /pins/two\n User file-user\n");
        let options = resolved(&config);
        assert_eq!(options.port, 22);
        assert_eq!(options.methods, [Method::Password]);
        assert_eq!(options.user, "alice");
        assert_eq!(
            options.known_hosts,
            [PathBuf::from("/pins/one"), PathBuf::from("/pins/two")]
        );
        config.ssh.auth = "none".into();
        config.ssh.known_hosts = Some("/pins/mine".into());
        let options = resolved(&config);
        assert_eq!(options.methods, [Method::PublicKey]);
        assert_eq!(options.known_hosts, [PathBuf::from("/pins/mine")]);
        assert_eq!(options.policy, HostKeyPolicy::Strict);
    }

    #[test]
    fn without_a_named_key_the_usual_ones_are_offered() {
        let options = resolved(&base());
        assert_eq!(options.identities.len(), DEFAULT_IDENTITIES.len());
        assert!(
            options
                .identities
                .iter()
                .all(|identity| identity.source == Source::Usual)
        );
    }

    #[test]
    fn none_and_dev_null_mean_no_configuration_files() {
        for value in ["none", "/dev/null"] {
            let mut config = base();
            config.ssh.config = Some(value.into());
            assert_eq!(resolved(&config).host, "alias", "{value}");
        }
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
                    authorization: Some(crate::services::auth::testing::signed_in("alice")),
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
            let params = Files::load(Some(path)).expect("parsed").query(
                "alias",
                None,
                None,
                MatchExec::Skip,
            );
            assert_eq!(names_credentials(&params), expected, "{entry}");
        }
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
    fn match_blocks_see_the_host_user_and_command() {
        let fixture = Fixture::new();
        for (criteria, command, matches) in [
            ("all", None, true),
            ("originalhost alias host real.*", None, true),
            ("host alias", None, false),
            ("user alice", None, true),
            ("user bob", None, false),
            ("!user bob", None, true),
            ("command top", Some("top"), true),
            ("command top", None, false),
            ("sessiontype shell", None, true),
            ("sessiontype shell", Some("top"), false),
            ("tagged prod", None, false),
        ] {
            let config = fixture.config(&format!(
                "Host alias\n HostName real.example\nMatch {criteria}\n ConnectTimeout 7\n"
            ));
            let connection = commands::Connection::default();
            let (_, options) =
                resolve(&config, &connection, "alice", command, MatchExec::Skip).expect("resolved");
            assert_eq!(
                options.connect_timeout == Duration::from_secs(7),
                matches,
                "{criteria} {command:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn match_exec_runs_for_a_connection_but_not_for_validation() {
        let fixture = Fixture::new();
        let marker = fixture.0.join("ran-alias");
        let config = fixture.config(&format!(
            "Match exec \"touch {}/ran-%n\"\n ConnectTimeout 7\n",
            fixture.0.display()
        ));
        let connection = commands::Connection::default();
        let _ = resolve(&config, &connection, "alice", None, MatchExec::Skip);
        assert!(!marker.exists());
        let (_, options) =
            resolve(&config, &connection, "alice", None, MatchExec::Run).expect("resolved");
        assert!(marker.exists());
        assert_eq!(options.connect_timeout, Duration::from_secs(7));
    }

    #[test]
    fn settings_that_would_change_whom_to_trust_are_refused_only_when_they_apply() {
        let fixture = Fixture::new();
        for directive in [
            "CanonicalizeHostname yes",
            "KnownHostsCommand /bin/id",
            "ProxyUseFdpass yes",
            "RevokedHostKeys /revoked",
        ] {
            let applies = fixture.config(&format!("Host alias\n {directive}\n"));
            assert!(
                matches!(
                    attempt(&applies, "alice"),
                    Err(BackendError::Ssh(
                        SshBackendError::UnsupportedConfigDirective { .. }
                    ))
                ),
                "{directive}"
            );
            let elsewhere = fixture.config(&format!("Host other\n {directive}\n"));
            assert!(attempt(&elsewhere, "alice").is_ok(), "{directive}");
        }
    }

    #[test]
    fn settings_without_effect_are_reported_and_do_not_prevent_a_connection() {
        let fixture = Fixture::new();
        let config = fixture.config("ForwardAgent yes\nLocalForward 8080 localhost:80\nGSSAPIAuthentication yes\nFutureOption yes\nServerAliveInterval 5\n");
        let files = Files::load(config.ssh.config.as_deref()).expect("parses");
        let ignored = files.ignored("alias").join(" ").to_lowercase();
        for name in [
            "forwardagent",
            "localforward",
            "gssapiauthentication",
            "futureoption",
        ] {
            assert!(ignored.contains(name), "{name}: {ignored}");
        }
        assert!(attempt(&config, "alice").is_ok());
        let files = Files::load(Some("none")).expect("no files");
        assert_eq!(files.ignored("alias"), Vec::<String>::new());
    }

    #[test]
    fn methods_can_be_turned_off_in_the_files() {
        let fixture = Fixture::new();
        let all = [
            Method::PublicKey,
            Method::KeyboardInteractive,
            Method::Password,
        ];
        for (settings, expected) in [
            ("", &all[..]),
            ("PasswordAuthentication no\n", &all[..2]),
            ("PubkeyAuthentication no\n", &all[1..]),
            ("BatchMode yes\n", &all[..1]),
            (
                "KbdInteractiveAuthentication no\nPasswordAuthentication no\n",
                &all[..1],
            ),
        ] {
            let mut config = fixture.config(settings);
            config.ssh.auth = "none".into();
            assert_eq!(resolved(&config).methods, expected, "{settings}");
        }
        let config = fixture.config("NumberOfPasswordPrompts 1\n");
        assert_eq!(resolved(&config).password_prompts, 1);
    }

    #[test]
    fn proxies_commands_and_variables_come_from_the_files() {
        let fixture = Fixture::new();
        let options = resolved(&fixture.config(
            "Host alias\n HostName real\n ProxyCommand nc -x proxy %h %p %r\n RemoteCommand tmux attach -t %r\n SetEnv ROLE=ops\n",
        ));
        assert_eq!(
            options.proxy,
            Proxy::Command("nc -x proxy real 22 alice".into())
        );
        assert_eq!(options.command.as_deref(), Some("tmux attach -t alice"));
        assert_eq!(options.environment, [("ROLE".into(), "ops".into())]);
        for settings in ["ProxyCommand none\n", "ProxyJump none\n", ""] {
            assert_eq!(
                resolved(&fixture.config(settings)).proxy,
                Proxy::Direct,
                "{settings}"
            );
        }
        let options = resolved(&fixture.config("ProxyJump one,two\n"));
        assert_eq!(options.proxy, Proxy::Jump(vec!["one".into(), "two".into()]));
    }

    #[test]
    fn the_config_file_chooses_how_strictly_host_keys_are_checked() {
        let fixture = Fixture::new();
        for (settings, policy) in [
            ("", HostKeyPolicy::AcceptNew),
            (
                "StrictHostKeyChecking accept-new\n",
                HostKeyPolicy::AcceptNew,
            ),
            ("StrictHostKeyChecking yes\n", HostKeyPolicy::Strict),
            ("StrictHostKeyChecking ask\n", HostKeyPolicy::AcceptNew),
            ("StrictHostKeyChecking no\n", HostKeyPolicy::Off),
            ("StrictHostKeyChecking off\n", HostKeyPolicy::Off),
            ("UserKnownHostsFile /dev/null\n", HostKeyPolicy::Off),
            ("UserKnownHostsFile none\n", HostKeyPolicy::Off),
        ] {
            assert_eq!(
                resolved(&fixture.config(settings)).policy,
                policy,
                "{settings}"
            );
        }
        // Strict checking against nothing trusts no host.
        let options =
            resolved(&fixture.config("StrictHostKeyChecking yes\nUserKnownHostsFile /dev/null\n"));
        assert_eq!(options.policy, HostKeyPolicy::Strict);
        assert!(options.known_hosts.is_empty());
    }

    #[test]
    fn known_hosts_set_in_wetty_wins_over_the_config_file() {
        let fixture = Fixture::new();
        for (setting, checking, policy) in [
            ("/pins", "no", HostKeyPolicy::Strict),
            ("/dev/null", "yes", HostKeyPolicy::Off),
        ] {
            let mut config = fixture.config(&format!("StrictHostKeyChecking {checking}\n"));
            config.ssh.known_hosts = Some(setting.into());
            assert_eq!(resolved(&config).policy, policy);
        }
    }

    #[test]
    fn agent_and_identity_tokens_use_effective_host_port_and_chosen_account() {
        let fixture = Fixture::new();
        let mut config = fixture.config("Host alias\n HostName real.example\n IdentityFile /keys/%h-%n-%p-%r-%%\n IdentityAgent /agent/%r.sock\n IdentitiesOnly yes\n UserKnownHostsFile /pins/%h-%p\n");
        config.ssh.port = 2022;
        let options = attempt(&config, "chosen").expect("selected user");
        assert_eq!(
            paths(&options),
            [Path::new("/keys/real.example-alias-2022-chosen-%")]
        );
        assert_eq!(
            options.known_hosts,
            [PathBuf::from("/pins/real.example-2022")]
        );
        assert_eq!(
            options.agent,
            Agent::Socket(PathBuf::from("/agent/chosen.sock"))
        );
        assert!(options.identities_only);
        let options = resolved(&fixture.config("IdentityAgent none\nIdentityFile none\n"));
        assert_eq!(options.agent, Agent::Disabled);
        assert!(options.identities.is_empty());
        assert_eq!(
            resolved(&fixture.config("IdentityAgent SSH_AUTH_SOCK\n")).agent,
            Agent::Environment
        );
        let options = resolved(&fixture.config("IdentityFile ${CARGO_MANIFEST_DIR}/key\n"));
        assert_eq!(
            paths(&options),
            [Path::new(env!("CARGO_MANIFEST_DIR")).join("key")]
        );
        for value in ["/keys/%x", "~other/key", "${WETTY_UNSET_VARIABLE}/key"] {
            let config = fixture.config(&format!("IdentityFile {value}\n"));
            assert!(attempt(&config, "alice").is_err(), "{value}");
        }
    }

    #[test]
    fn config_parse_keeps_concrete_source_and_include_cycles_fail() {
        use std::error::Error;
        let fixture = Fixture::new();
        let config = fixture.config("Port invalid\n");
        let error = attempt(&config, "alice").err().expect("parse failure");
        assert!(matches!(
            &error,
            BackendError::Ssh(SshBackendError::ConfigParse { .. })
        ));
        assert!(
            error
                .source()
                .expect("SSH error")
                .source()
                .expect("parser source")
                .is::<Box<ssh2_config::SshParserError>>()
        );
        let config = fixture.config(&format!("Include {}\n", fixture.0.join("config").display()));
        assert!(
            matches!(attempt(&config, "alice"), Err(BackendError::Ssh(SshBackendError::ConfigParse { source, .. })) if matches!(*source, ssh2_config::SshParserError::IncludeCycle(_)))
        );
    }

    #[cfg(unix)]
    #[test]
    fn regular_file_checks_prevent_fifo_config_and_includes_from_hanging() {
        let fixture = Fixture::new();
        let fifo = fixture.0.join("fifo");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .expect("create FIFO fixture")
                .success()
        );
        let config = fixture.config(&format!("Include {}\n", fifo.display()));
        assert!(matches!(
            attempt(&config, "alice"),
            Err(BackendError::Ssh(SshBackendError::NotRegularFile { .. }))
        ));
        let mut config = base();
        config.ssh.config = Some(fifo.to_string_lossy().into_owned());
        assert!(matches!(
            attempt(&config, "alice"),
            Err(BackendError::Ssh(SshBackendError::NotRegularFile { .. }))
        ));
    }
}
