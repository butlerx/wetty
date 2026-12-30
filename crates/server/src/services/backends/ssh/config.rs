//! A deliberately strict, non-executing subset of operator-selected OpenSSH config.

use std::io::{BufReader, Read};
use std::path::{Component, Path, PathBuf};

use ssh2_config::{HostParams, MatchCriterion, ParseRule, SshConfig, StrictHostKeyChecking};

use super::{BackendError, HostKeyPolicy, SshBackendError, configured_path, methods};
use crate::{config::CommandConfig, services::commands};

pub(super) const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_CONFIG_BYTES: usize = 4 * 1024 * 1024;
const MAX_INCLUDE_DEPTH: usize = 16;
const MAX_INCLUDE_FILES: usize = 128;
const MAX_GLOB_ENTRIES: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Agent {
    Environment,
    Disabled,
    Socket(PathBuf),
}

pub(super) struct Resolved {
    pub host: String,
    pub port: u16,
    pub user: Option<String>,
    pub auth: String,
    pub known_hosts: Vec<PathBuf>,
    pub policy: HostKeyPolicy,
    pub identities: Vec<PathBuf>,
    pub explicit_key: bool,
    pub agent: Agent,
    pub identities_only: bool,
}

/// Resolve the original alias before replacing it with `HostName`. No option is
/// obtained from browser input except the existing, explicitly allowed overrides.
pub(super) fn resolve(
    config: &CommandConfig,
    connection: &commands::Connection,
) -> Result<Resolved, BackendError> {
    resolve_for_user(config, connection, None)
}

pub(super) fn resolve_for_user(
    config: &CommandConfig,
    connection: &commands::Connection,
    selected_user: Option<&str>,
) -> Result<Resolved, BackendError> {
    let overrides = commands::url_overrides(
        connection.referer.as_deref(),
        config.ssh.allow_remote_hosts,
        config.ssh.allow_remote_command,
    );
    let destination = overrides.get("host").unwrap_or(&config.ssh.host);
    let (host_user, alias) = destination
        .rsplit_once('@')
        .map_or((None, destination.as_str()), |(user, host)| {
            (Some(user), host)
        });
    let alias = host(alias)?;
    if let Some(user) = host_user {
        check_user(&alias, user)?;
    }
    let params = config
        .ssh
        .config
        .as_ref()
        .map(|path| load(path))
        .transpose()?;
    let matched = params.as_ref().map(|config| config.query(&alias));
    let has_file = matched.is_some();
    let matched = matched.as_ref();
    let user = select_user(
        config,
        connection,
        matched,
        host_user.map(|user| (user, overrides.contains_key("host"))),
        selected_user,
    )?;
    if let Some(user) = &user {
        check_user(&alias, user)?;
    }
    let effective_host = matched
        .and_then(|params| params.host_name.as_deref())
        .map_or(Ok(alias.clone()), |value| {
            let value = expand_tokens(value, &alias, &alias, 22, user.as_deref(), true)?;
            host(&value)
        })?;
    let port = select_port(config, matched, overrides.get("port").map(String::as_str))?;
    let auth = if !has_file || config.ssh.config_overrides.auth {
        config.ssh.auth.clone()
    } else {
        matched
            .and_then(|params| params.preferred_authentications.clone())
            .unwrap_or_else(|| "publickey,password".to_owned())
    };
    methods(&auth)?;
    let (known_hosts, policy) = host_key_options(
        config,
        matched,
        &alias,
        &effective_host,
        port,
        user.as_deref(),
    )?;
    let (identities, agent) = identity_options(
        config,
        matched,
        &alias,
        &effective_host,
        port,
        user.as_deref(),
    )?;
    Ok(Resolved {
        host: effective_host,
        port,
        user,
        auth,
        known_hosts,
        policy,
        identities,
        explicit_key: config.ssh.key.is_some(),
        agent,
        identities_only: matched
            .and_then(|params| params.identities_only)
            .unwrap_or(false),
    })
}

/// The account to sign in as: the caller's choice, one named in the destination
/// (`host_user`, with whether the browser supplied it), or the first that the
/// page, `WeTTY`, the config file or the visitor's sign-in names.
///
/// # Errors
/// Refuses a browser's `?host=user@host` when the server would sign a verified
/// visitor in to somebody else's account; `/ssh/<user>` is bound by the same rule.
fn select_user(
    config: &CommandConfig,
    connection: &commands::Connection,
    matched: Option<&HostParams>,
    host_user: Option<(&str, bool)>,
    selected: Option<&str>,
) -> Result<Option<String>, SshBackendError> {
    let server_credentials =
        config.ssh.holds_credentials() || matched.is_some_and(names_credentials);
    let configured = config
        .ssh
        .user
        .as_deref()
        .filter(|user| !user.is_empty())
        .or_else(|| matched.and_then(|params| params.user.as_deref()));
    let allowed =
        selected.or_else(|| commands::username(connection, configured, server_credentials));
    if let Some((user, true)) = host_user
        && server_credentials
        && connection.verified_username().is_some()
        && allowed != Some(user)
    {
        return Err(SshBackendError::UserNotAllowed {
            user: user.to_owned(),
        });
    }
    Ok(selected
        .or(host_user.map(|(user, _)| user))
        .or(allowed)
        .map(str::to_owned))
}

/// The port from, in order: the browser's permitted override, an explicit
/// `WeTTY` port, or the config file.
fn select_port(
    config: &CommandConfig,
    matched: Option<&HostParams>,
    requested: Option<&str>,
) -> Result<u16, SshBackendError> {
    let port = match (requested, matched) {
        (Some(value), _) => {
            value
                .parse::<u16>()
                .map_err(|source| SshBackendError::InvalidPort {
                    value: value.to_owned(),
                    source,
                })?
        }
        (None, Some(params)) if !config.ssh.config_overrides.port => params.port.unwrap_or(22),
        (None, _) => config.ssh.port,
    };
    if port == 0 {
        return Err(SshBackendError::ZeroPort);
    }
    Ok(port)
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

fn identity_options(
    config: &CommandConfig,
    matched: Option<&HostParams>,
    alias: &str,
    effective_host: &str,
    port: u16,
    user: Option<&str>,
) -> Result<(Vec<PathBuf>, Agent), BackendError> {
    let mut identities = Vec::new();
    // Explicit WeTTY keys precede the matching IdentityFile entries.
    if let Some(key) = &config.ssh.key {
        identities.push(configured_path(key)?);
    }
    for path in matched
        .and_then(|params| params.identity_file.as_ref())
        .into_iter()
        .flatten()
    {
        let value = path.to_string_lossy();
        if value.eq_ignore_ascii_case("none") {
            continue;
        }
        let value = expand_tokens(&value, alias, effective_host, port, user, false)?;
        identities.push(configured_path(&value)?);
    }
    let agent = match matched.and_then(|params| params.identity_agent.as_deref()) {
        None | Some("SSH_AUTH_SOCK") => Agent::Environment,
        Some(value) if value.eq_ignore_ascii_case("none") => Agent::Disabled,
        Some(value) => {
            let value = expand_tokens(value, alias, effective_host, port, user, false)?;
            Agent::Socket(configured_path(&value)?)
        }
    };
    Ok((identities, agent))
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
/// `ssh.knownHosts` wins over the config file. Naming a file means the operator
/// filled it in, so other hosts are refused; `/dev/null` turns checking off.
/// When nothing says otherwise, a host's first key is remembered.
fn host_key_options(
    config: &CommandConfig,
    matched: Option<&HostParams>,
    alias: &str,
    effective_host: &str,
    port: u16,
    user: Option<&str>,
) -> Result<(Vec<PathBuf>, HostKeyPolicy), BackendError> {
    let (files, checking) = if config.ssh.config_overrides.known_hosts {
        let files = vec![config.ssh.known_hosts.clone()];
        let checking = if discards_keys(&config.ssh.known_hosts)? {
            StrictHostKeyChecking::No
        } else {
            StrictHostKeyChecking::Yes
        };
        (files, Some(checking))
    } else {
        (
            matched
                .and_then(|params| params.user_known_hosts_file.clone())
                .unwrap_or_else(|| vec![config.ssh.known_hosts.clone()]),
            matched.and_then(|params| params.strict_host_key_checking),
        )
    };
    let policy = match checking {
        None | Some(StrictHostKeyChecking::AcceptNew) => HostKeyPolicy::AcceptNew,
        Some(StrictHostKeyChecking::No) => return Ok((Vec::new(), HostKeyPolicy::Off)),
        // `yes`, and `ask`: that would put the question to whoever opened the
        // page, who has no way to check the answer.
        Some(_) => HostKeyPolicy::Strict,
    };
    let mut kept = Vec::with_capacity(files.len());
    for value in &files {
        let value = expand_tokens(value, alias, effective_host, port, user, false)?;
        if !discards_keys(&value)? {
            kept.push(configured_path(&value)?);
        }
    }
    match (kept.is_empty(), policy) {
        (false, _) => Ok((kept, policy)),
        (true, HostKeyPolicy::Strict) => Err(SshBackendError::UnsafeKnownHosts {
            path: files.first().map(PathBuf::from).unwrap_or_default(),
        }
        .into()),
        (true, _) => Ok((kept, HostKeyPolicy::Off)),
    }
}

/// Whether a `known_hosts` setting names nowhere to keep keys.
fn discards_keys(value: &str) -> Result<bool, BackendError> {
    let null = Path::new("/dev/null");
    let path = configured_path(value)?;
    Ok(value.eq_ignore_ascii_case("none")
        || path == null
        || path.canonicalize().is_ok_and(|path| path == null))
}

fn expand_tokens(
    value: &str,
    alias: &str,
    host: &str,
    port: u16,
    user: Option<&str>,
    hostname: bool,
) -> Result<String, BackendError> {
    if value.contains('$') {
        return Err(SshBackendError::UnsupportedConfigEnvVar {
            value: value.to_owned(),
        }
        .into());
    }
    let mut result = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            result.push(c);
            continue;
        }
        match chars.next() {
            Some('%') => result.push('%'),
            Some('h') => result.push_str(if hostname { alias } else { host }),
            Some('n') if !hostname => result.push_str(alias),
            Some('p') if !hostname => result.push_str(&port.to_string()),
            // User discovery may precede the browser prompt. Defer this token
            // until spawn resolves again with the caller's selected account.
            Some('r') if !hostname => result.push_str(user.unwrap_or("%r")),
            token => {
                return Err(SshBackendError::UnsupportedConfigPathToken {
                    value: value.to_owned(),
                    token,
                }
                .into());
            }
        }
    }
    if result.starts_with('~') && result != "~" && !result.starts_with("~/") {
        return Err(SshBackendError::UnsupportedConfigPolicy {
            directive: "path".into(),
            value: "~user expansion".into(),
        }
        .into());
    }
    Ok(result)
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
        .parse(&mut BufReader::new(contents.as_bytes()), ParseRule::STRICT)
        .map_err(|source| {
            SshBackendError::ConfigParse {
                path: path.to_owned(),
                source: Box::new(source),
            }
            .into()
        })
}

fn load(value: &str) -> Result<SshConfig, BackendError> {
    let path = configured_path(value)?;
    let mut files = 0;
    let mut bytes = 0;
    let contents = preflight(&path, &mut Vec::new(), &mut files, &mut bytes)?;
    let parsed = parse(&contents, &path)?;
    // Inspect every stored block, not just matching ones. IgnoreUnknown must
    // never turn a requested unsupported behavior into silent success.
    for block in parsed.get_hosts() {
        if let Some(directive) = block
            .params
            .unsupported_fields
            .keys()
            .chain(block.params.ignored_fields.keys())
            .next()
        {
            return Err(unsupported(&path, directive));
        }
        if let Some(criteria) = &block.criteria {
            for clause in criteria {
                if !matches!(
                    clause.criterion,
                    MatchCriterion::All | MatchCriterion::Host(_) | MatchCriterion::OriginalHost(_)
                ) {
                    return Err(unsupported(&path, &format!("Match {clause}")));
                }
            }
        }
        check_params(&path, &block.params)?;
    }
    Ok(parsed)
}

fn unsupported(path: &Path, directive: &str) -> BackendError {
    SshBackendError::UnsupportedConfigDirective {
        path: path.to_owned(),
        directive: directive.to_owned(),
    }
    .into()
}

fn check_params(path: &Path, params: &HostParams) -> Result<(), BackendError> {
    // Clearing ONLY implemented fields and comparing with a pristine instance
    // also catches future typed fields added by the vendor crate.
    let mut remainder = params.clone();
    remainder.user = None;
    remainder.host_name = None;
    remainder.port = None;
    remainder.user_known_hosts_file = None;
    remainder.preferred_authentications = None;
    remainder.identity_file = None;
    remainder.identity_agent = None;
    remainder.identities_only = None;
    remainder.strict_host_key_checking = None;
    remainder.ignore_unknown = None;
    if remainder != HostParams::new(&ssh2_config::DefaultAlgorithms::default()) {
        return Err(unsupported(path, "unimplemented option"));
    }
    Ok(())
}

fn preflight(
    path: &Path,
    stack: &mut Vec<PathBuf>,
    files: &mut usize,
    bytes: &mut usize,
) -> Result<String, BackendError> {
    *files += 1;
    if stack.len() >= MAX_INCLUDE_DEPTH || *files > MAX_INCLUDE_FILES {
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
    *bytes += contents.len();
    if *bytes > MAX_CONFIG_BYTES {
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
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((keyword, args)) = line.split_once(|c: char| c == '=' || c.is_whitespace()) else {
            continue; // The STRICT parser supplies its concrete syntax error.
        };
        let keyword = keyword.to_ascii_lowercase();
        if !matches!(
            keyword.as_str(),
            "host"
                | "match"
                | "include"
                | "ignoreunknown"
                | "user"
                | "hostname"
                | "port"
                | "userknownhostsfile"
                | "preferredauthentications"
                | "identityagent"
                | "identitiesonly"
                | "identityfile"
                | "stricthostkeychecking"
        ) {
            return Err(unsupported(path, keyword.as_str()));
        }
        if keyword != "include" {
            continue;
        }
        // Reuse the vendor's path tokenizer (including quotes and comments),
        // without permitting it to open any files during this preflight.
        let paths = parse(&format!("IdentityFile {args}\n"), path)?
            .query("*")
            .identity_file
            .unwrap_or_default();
        for pattern in paths {
            let value = pattern.to_string_lossy();
            let value = expand_tokens(&value, "", "", 22, None, false)?;
            let mut pattern = configured_path(&value)?;
            if !pattern.is_absolute() {
                pattern = configured_path("~/.ssh")?.join(pattern);
            }
            for included in expand_glob(&pattern)? {
                preflight(&included, stack, files, bytes)?;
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
    use super::super::configured_user;
    use super::*;
    use crate::config::{SshConfig as BackendConfig, SshConfigOverrides};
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
                known_hosts: "~/.ssh/known_hosts".into(),
                allow_remote_hosts: false,
                allow_remote_command: false,
                pass: None,
                key: None,
                config: None,
                config_overrides: SshConfigOverrides::default(),
            },
            command: "login".into(),
            force_ssh: true,
        }
    }
    fn resolved(config: &CommandConfig) -> Resolved {
        resolve(config, &commands::Connection::default()).expect("resolved config")
    }

    #[test]
    fn original_alias_wildcards_negation_and_first_values() {
        let fixture = Fixture::new();
        let mut config = fixture.config("User global\nHost a* !avoid\n HostName real.example\n User ignored\n Port 2022\nHost real.example\n Port 9999\nHost *\n Port 2200\n");
        let options = resolved(&config);
        assert_eq!(options.user.as_deref(), Some("global"));
        assert_eq!(options.host, "real.example");
        assert_eq!(options.port, 2022);
        config.ssh.host = "avoid".into();
        let options = resolved(&config);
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
        assert_eq!(options.user.as_deref(), Some("deploy"));
        assert_eq!(options.port, 2022);
        assert_eq!(
            options.identities,
            [
                "/keys/explicit",
                "/keys/first",
                "/keys/second",
                "/keys/third",
                "/keys/fourth"
            ]
            .map(PathBuf::from)
        );
        let config = fixture.config(&format!(
            "Host other\n Include {}/*.conf\nHost alias\n User local\n",
            fixture.0.display()
        ));
        assert_eq!(resolved(&config).user.as_deref(), Some("local"));
    }

    #[test]
    fn implicit_defaults_yield_to_file_but_explicit_defaults_win() {
        let fixture = Fixture::new();
        let mut config = fixture.config("Host alias\n Port 2022\n PreferredAuthentications publickey\n UserKnownHostsFile /pins/one /pins/two\n User file-user\n");
        let options = resolved(&config);
        assert_eq!(options.port, 2022);
        assert_eq!(options.auth, "publickey");
        assert_eq!(
            options.known_hosts,
            [PathBuf::from("/pins/one"), PathBuf::from("/pins/two")]
        );
        config.ssh.config_overrides = SshConfigOverrides {
            port: true,
            auth: true,
            known_hosts: true,
        };
        config.ssh.user = Some("explicit-user".into());
        let options = resolved(&config);
        assert_eq!(options.port, 22);
        assert_eq!(options.auth, "password");
        assert_eq!(options.user.as_deref(), Some("explicit-user"));
        assert_eq!(
            options.known_hosts,
            [configured_path("~/.ssh/known_hosts").expect("home")]
        );
    }

    #[test]
    fn config_presence_changes_only_backend_fallback_auth() {
        let fixture = Fixture::new();
        assert_eq!(resolved(&base()).auth, "password");
        let options = resolved(&fixture.config("Host other\n User ignored\n"));
        assert_eq!(options.auth, "publickey,password");
        assert_eq!(options.port, 22);
        assert_eq!(options.user, None);
        assert_eq!(
            options.known_hosts,
            [configured_path("~/.ssh/known_hosts").expect("home")]
        );
    }

    #[test]
    fn configured_user_discovers_file_account_and_respects_explicit_identity() {
        let fixture = Fixture::new();
        let mut config = fixture.config("Host alias\n User deploy\n");
        let mut connection = commands::Connection::default();
        assert_eq!(
            configured_user(&config, &connection)
                .expect("file user")
                .as_deref(),
            Some("deploy")
        );
        config.ssh.user = Some("explicit".into());
        assert_eq!(
            configured_user(&config, &connection)
                .expect("explicit user")
                .as_deref(),
            Some("explicit")
        );
        connection.referer = Some("http://localhost/wetty/ssh/path-user".into());
        assert_eq!(
            configured_user(&config, &connection)
                .expect("path user")
                .as_deref(),
            Some("path-user")
        );
        assert_eq!(
            configured_user(&base(), &commands::Connection::default()).expect("missing user"),
            None
        );
        config.ssh.user = None;
        config.ssh.host = "host-user@alias".into();
        assert_eq!(
            configured_user(&config, &commands::Connection::default())
                .expect("host user")
                .as_deref(),
            Some("host-user")
        );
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
                let user = configured_user(&config, &connection).expect("allowed account");
                assert_eq!(user.as_deref(), Some(expected));

                connection.referer = Some("http://localhost/wetty?host=root%40alias".into());
                assert!(matches!(
                    configured_user(&config, &connection),
                    Err(BackendError::Ssh(SshBackendError::UserNotAllowed { user })) if user == "root"
                ));

                connection.referer =
                    Some(format!("http://localhost/wetty?host={expected}%40alias"));
                let user = configured_user(&config, &connection).expect("own account");
                assert_eq!(user.as_deref(), Some(expected));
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
            let params = load(path).expect("parsed").query("alias");
            assert_eq!(names_credentials(&params), expected, "{entry}");
        }
    }

    #[test]
    fn allowed_url_alias_port_and_user_are_resolved_together() {
        let fixture = Fixture::new();
        let mut config = fixture.config("Host alias\n User original\nHost remote\n HostName resolved.example\n Port 2222\n User file-user\n");
        let connection = commands::Connection {
            referer: Some("http://localhost/wetty?host=url-user%40remote&port=22".into()),
            ..Default::default()
        };
        let options = resolve(&config, &connection).expect("disallowed URL");
        assert_eq!(options.host, "alias");
        assert_eq!(options.user.as_deref(), Some("original"));
        config.ssh.allow_remote_hosts = true;
        let options = resolve(&config, &connection).expect("allowed URL");
        assert_eq!(options.host, "resolved.example");
        assert_eq!(options.port, 22);
        assert_eq!(options.user.as_deref(), Some("url-user"));
    }

    #[test]
    fn match_all_host_and_originalhost_have_correct_inputs() {
        let fixture = Fixture::new();
        let config = fixture.config("Host alias\n HostName real.example\nMatch originalhost alias host real.*\n User deploy\nMatch all\n Port 2022\n");
        let options = resolved(&config);
        assert_eq!(options.user.as_deref(), Some("deploy"));
        assert_eq!(options.port, 2022);
    }

    #[test]
    fn unimplemented_options_are_never_silently_ignored_even_in_inactive_blocks() {
        let fixture = Fixture::new();
        for directive in [
            "ProxyCommand echo unsafe",
            "ProxyJump bastion",
            "RemoteCommand id",
            "LocalCommand id",
            "LocalForward 8080 localhost:80",
            "RemoteForward 8080 localhost:80",
            "DynamicForward 1080",
            "ForwardAgent no",
            "CanonicalizeHostname no",
            "KnownHostsCommand id",
            "RevokedHostKeys /revoked",
            "HostKeyAlias different",
            "VerifyHostKeyDNS no",
            "UpdateHostKeys no",
            "Ciphers aes128-ctr",
            "PasswordAuthentication no",
            "PubkeyAuthentication no",
            "PermitLocalCommand no",
            "SendEnv LANG",
            "ConnectTimeout none",
            "IgnoreUnknown FutureOption\n FutureOption ignored",
        ] {
            let config = fixture.config(&format!("Host inactive\n {directive}\n"));
            assert!(
                matches!(
                    resolve(&config, &commands::Connection::default()),
                    Err(BackendError::Ssh(
                        SshBackendError::UnsupportedConfigDirective { .. }
                    ))
                ),
                "{directive}"
            );
        }
        for criterion in [
            "exec \"touch /never-run-wetty-config\"",
            "!exec false",
            "user deploy",
            "localuser root",
            "final",
            "canonical",
            "command id",
            "sessiontype shell",
            "localnetwork 127.0.0.0/8",
            "tagged prod",
        ] {
            let config = fixture.config(&format!("Match {criterion}\n User deploy\n"));
            assert!(
                matches!(
                    resolve(&config, &commands::Connection::default()),
                    Err(BackendError::Ssh(
                        SshBackendError::UnsupportedConfigDirective { .. }
                    ))
                ),
                "{criterion}"
            );
        }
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
            ("StrictHostKeyChecking ask\n", HostKeyPolicy::Strict),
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
        for path in ["none", "/dev/null"] {
            let config = fixture.config(&format!(
                "StrictHostKeyChecking yes\nUserKnownHostsFile {path}\n"
            ));
            assert!(matches!(
                resolve(&config, &commands::Connection::default()),
                Err(BackendError::Ssh(SshBackendError::UnsafeKnownHosts { .. }))
            ));
        }
    }

    #[test]
    fn known_hosts_set_in_wetty_wins_over_the_config_file() {
        let fixture = Fixture::new();
        let mut config = fixture.config("StrictHostKeyChecking no\n");
        config.ssh.config_overrides.known_hosts = true;
        assert_eq!(resolved(&config).policy, HostKeyPolicy::Strict);
        let mut config = fixture.config("StrictHostKeyChecking yes\n");
        config.ssh.config_overrides.known_hosts = true;
        config.ssh.known_hosts = "/dev/null".into();
        assert_eq!(resolved(&config).policy, HostKeyPolicy::Off);
    }

    #[test]
    fn agent_and_identity_tokens_use_effective_host_port_and_chosen_account() {
        let fixture = Fixture::new();
        let config = fixture.config("Host alias\n HostName real.example\n Port 2022\n User file-user\n IdentityFile /keys/%h-%n-%p-%r-%%\n IdentityAgent /agent/%r.sock\n IdentitiesOnly yes\n UserKnownHostsFile /pins/%h-%p\n");
        let options = resolve_for_user(&config, &commands::Connection::default(), Some("chosen"))
            .expect("selected user");
        assert_eq!(
            options.identities,
            [PathBuf::from("/keys/real.example-alias-2022-chosen-%")]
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
        assert_eq!(
            resolved(&fixture.config("IdentityAgent none\nIdentityFile none\n")).agent,
            Agent::Disabled
        );
        assert!(
            resolved(&fixture.config("IdentityFile none\n"))
                .identities
                .is_empty()
        );
        assert_eq!(
            resolved(&fixture.config("IdentityAgent SSH_AUTH_SOCK\n")).agent,
            Agent::Environment
        );
        for value in ["/keys/%x", "~other/key"] {
            assert!(
                resolve(
                    &fixture.config(&format!("IdentityFile {value}\n")),
                    &commands::Connection::default()
                )
                .is_err()
            );
        }
        assert!(matches!(
            resolve(
                &fixture.config("IdentityAgent ${AGENT}\n"),
                &commands::Connection::default()
            ),
            Err(BackendError::Ssh(
                SshBackendError::UnsupportedConfigEnvVar { .. }
            ))
        ));
    }

    #[test]
    fn config_parse_keeps_concrete_source_and_include_cycles_fail() {
        use std::error::Error;
        let fixture = Fixture::new();
        let config = fixture.config("Port invalid\n");
        let error = resolve(&config, &commands::Connection::default())
            .err()
            .expect("parse failure");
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
            matches!(resolve(&config, &commands::Connection::default()), Err(BackendError::Ssh(SshBackendError::ConfigParse { source, .. })) if matches!(*source, ssh2_config::SshParserError::IncludeCycle(_)))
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
            resolve(&config, &commands::Connection::default()),
            Err(BackendError::Ssh(SshBackendError::NotRegularFile { .. }))
        ));
        let mut config = base();
        config.ssh.config = Some(fifo.to_string_lossy().into_owned());
        assert!(matches!(
            resolve(&config, &commands::Connection::default()),
            Err(BackendError::Ssh(SshBackendError::NotRegularFile { .. }))
        ));
    }
}
