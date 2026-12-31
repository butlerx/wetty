//! Turning the command line and the files into everything a connection needs.

use std::path::PathBuf;
use std::time::Duration;

use ssh2_config::{CanonicalizeHostname, HostParams, PubkeyAuthentication, StrictHostKeyChecking};

use super::destination::{check_user, host};
use super::files::local_user;
use super::tokens::Names;
use super::{
    Agent, BackendError, CommandLine, Files, Identity, MatchExec, Proxy, Resolved, Source,
    SshBackendError,
};
use crate::services::backends::ssh::auth::{Method, methods};
use crate::services::backends::ssh::host_keys::{HostKeyPolicy, SystemTrust};
use crate::services::backends::ssh::paths::{configured_path, discards};
use crate::services::backends::ssh::{algorithms, patterns};

/// How long to wait for a server to accept a connection and prove who it is.
/// The visitor can leave sooner.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(120);
/// OpenSSH's `NumberOfPasswordPrompts`.
const PASSWORD_PROMPTS: usize = 3;
/// The keys OpenSSH offers when nothing names one.
pub(crate) const DEFAULT_IDENTITIES: [&str; 5] = [
    "~/.ssh/id_rsa",
    "~/.ssh/id_ecdsa",
    "~/.ssh/id_ecdsa_sk",
    "~/.ssh/id_ed25519",
    "~/.ssh/id_ed25519_sk",
];

impl Files {
    /// What the command line and the files say about one host.
    pub(crate) fn settle(
        &self,
        line: &CommandLine<'_>,
        exec: MatchExec<'_>,
    ) -> Result<Resolved, BackendError> {
        let alias = line.alias;
        let params = self.query(line, exec)?;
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
            (Some(command), _) if !is_none(command) => Proxy::Command(names.command(command)?),
            (None, Some(jumps)) if !jumps.iter().any(is_none) => Proxy::Jump(jumps.clone()),
            _ => Proxy::Direct,
        };
        let command = params
            .remote_command
            .as_ref()
            .filter(|command| !is_none(command))
            .map(|command| names.command(command))
            .transpose()?;
        Ok(Resolved {
            methods: allowed_methods(line.auth, &params)?,
            password_prompts: params
                .number_of_password_prompts
                .unwrap_or(PASSWORD_PROMPTS),
            known_hosts,
            system_known_hosts: system_known_hosts(&params, &names)?,
            // `ssh.knownHosts` lists every host the operator allows.
            system_trust: match line.known_hosts {
                Some(_) => SystemTrust::RevokeOnly,
                None => SystemTrust::Vouch,
            },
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
            preferred: algorithms::preferred(&params)?,
            takes_server_password: false,
            host: effective_host,
            port,
            user,
        })
    }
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

pub(crate) fn allowed_methods(
    auth: Option<&str>,
    params: &HostParams,
) -> Result<Vec<Method>, BackendError> {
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

/// The files a system administrator lists hosts in.
fn system_known_hosts(
    params: &HostParams,
    names: &Names<'_>,
) -> Result<Vec<PathBuf>, BackendError> {
    let usual = || {
        vec![
            "/etc/ssh/ssh_known_hosts".to_owned(),
            "/etc/ssh/ssh_known_hosts2".to_owned(),
        ]
    };
    params
        .global_known_hosts_file
        .clone()
        .unwrap_or_else(usual)
        .iter()
        .map(|path| names.path(path))
        .collect()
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

#[cfg(test)]
mod tests {
    use super::super::testing::{Fixture, attempt, base, resolved};
    use super::*;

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
            let options = resolved(&config);
            assert_eq!(options.policy, policy);
            assert_eq!(options.system_trust, SystemTrust::RevokeOnly);
        }
        // The files' own list is one more place to look, as in OpenSSH.
        let options = resolved(&fixture.config("UserKnownHostsFile /pins\n"));
        assert_eq!(options.system_trust, SystemTrust::Vouch);
    }
}
