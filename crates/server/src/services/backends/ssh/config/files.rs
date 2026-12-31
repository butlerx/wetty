//! The OpenSSH configuration files, and what they say about one host.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use ssh2_config::{HostParams, HostQuery, MatchCriterion, SshConfig};

use super::include::{Limits, parse, preflight};
use super::tokens::Names;
use super::{BackendError, CommandLine, MatchExec, SshBackendError};
use crate::services::backends::ssh::paths::{configured_path, discards};
use crate::services::backends::ssh::patterns;

/// The configuration files that apply: the one the operator named (`ssh -F`),
/// or the account's and then the system's.
pub(crate) struct Files(SshConfig);

impl Files {
    pub(crate) fn load(named: Option<&str>) -> Result<Self, BackendError> {
        let mut limits = Limits::default();
        let contents = match named {
            Some(value) if discards(value)? => String::new(),
            Some(value) => preflight(&configured_path(value)?, &mut Vec::new(), &mut limits)?,
            None => default_files()
                .into_iter()
                .filter(|path| is_present(path))
                .map(|path| {
                    preflight(&path, &mut Vec::new(), &mut limits)?;
                    Ok(format!("Include \"{}\"\n", path.display()))
                })
                .collect::<Result<String, BackendError>>()?,
        };
        parse(&contents, Path::new(named.unwrap_or("ssh_config"))).map(Self)
    }

    /// What the files say about `line`'s host.
    ///
    /// # Errors
    /// Refuses a host or username that isn't safe in a `Match exec` command, and
    /// a command that takes too long.
    pub(super) fn query(
        &self,
        line: &CommandLine<'_>,
        exec: MatchExec<'_>,
    ) -> Result<HostParams, BackendError> {
        // For `%p`: a jump host's port may itself come from the files.
        let port = match (line.port, exec) {
            (Some(port), _) => port,
            (None, MatchExec::Run(_)) => self.query(line, MatchExec::Skip)?.port.unwrap_or(22),
            (None, MatchExec::Skip) => 22,
        };
        let mut query = HostQuery::new(line.alias);
        if let Some(user) = line.user {
            query = query.user(user);
        }
        if let Some(local) = local_user() {
            query = query.local_user(local);
        }
        let command = line.command.map(str::to_owned);
        let allowance = match exec {
            MatchExec::Run(allowance) => Some(allowance.clone()),
            MatchExec::Skip => None,
        };
        // A criterion can only match or not, so a refusal is kept for afterwards.
        let refused = Arc::new(Mutex::new(None));
        let refusal = Arc::clone(&refused);
        let params = self
            .0
            .clone()
            .match_hook(move |context| match context.criterion {
                MatchCriterion::Exec(line) => {
                    let allowance = allowance.as_ref()?;
                    let names = Names {
                        alias: context.original_host,
                        host: context.host,
                        port,
                        user: context.user.unwrap_or_default(),
                        key: context.host,
                    };
                    let matched = names
                        .command(line)
                        .and_then(|line| Ok(allowance.run(&line)?));
                    match matched {
                        Ok(matched) => Some(matched),
                        Err(BackendError::Ssh(
                            error @ (SshBackendError::UnsafeCommandValue { .. }
                            | SshBackendError::MatchExecTimeout),
                        )) => {
                            *refusal.lock().unwrap_or_else(PoisonError::into_inner) = Some(error);
                            Some(false)
                        }
                        Err(_) => None,
                    }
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
            .query_with(&query);
        let refused = refused
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        refused.map_or(Ok(params), |error| Err(error.into()))
    }

    /// Settings for this host that have no effect here, for the operator to know.
    pub(crate) fn ignored(&self, alias: &str) -> Result<Vec<String>, BackendError> {
        let line = CommandLine {
            alias,
            ..CommandLine::default()
        };
        let params = self.query(&line, MatchExec::Skip)?;
        let on = |value: Option<bool>| value == Some(true);
        Ok([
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
        .collect())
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

/// Whether there is a file to read. As with `ssh`, one of its own files that
/// can't be opened doesn't count. Anything but a regular file does, unopened
/// because a FIFO would block, and is refused when it is read.
fn is_present(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|metadata| !metadata.is_file() || File::open(path).is_ok())
}

/// The name of the account `WeTTY` runs as.
pub(crate) fn local_user() -> Option<String> {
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

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::time::Duration;

    use super::super::match_exec::Allowance;
    use super::super::testing::{Fixture, attempt, base, from_files, paths, resolved};
    use super::super::{Source, resolve};
    use super::*;
    use crate::services::backends::ssh::testing::referer;
    use crate::services::commands;

    fn allowance() -> Allowance {
        Allowance::new(Duration::from_secs(30))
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

    #[cfg(unix)]
    #[test]
    fn a_default_file_is_checked_without_opening_a_fifo() {
        let fixture = Fixture::new();
        let fifo = fixture.0.join("fifo");
        let made = Command::new("mkfifo").arg(&fifo).status();
        assert!(made.expect("mkfifo").success());
        // Opening it would wait for a writer that never comes.
        assert!(is_present(&fifo));
        fixture.file("regular", "");
        assert!(is_present(&fixture.0.join("regular")));
        assert!(!is_present(&fixture.0.join("missing")));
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
        let (_, options) = resolve(
            &config,
            &connection,
            "alice",
            None,
            MatchExec::Run(&allowance()),
        )
        .expect("resolved");
        assert!(marker.exists());
        assert_eq!(options.connect_timeout, Duration::from_secs(7));
    }

    #[cfg(unix)]
    #[test]
    fn match_exec_sees_the_port_of_the_destination_and_of_jump_hosts() {
        let fixture = Fixture::new();
        let mut config = fixture.config(
            "Host jump\n Port 2200\nMatch exec \"test %p = 2222 || test %p = 2200\"\n ConnectTimeout 7\n",
        );
        config.ssh.port = 2222;
        let connection = commands::Connection::default();
        let (files, target) = resolve(
            &config,
            &connection,
            "alice",
            None,
            MatchExec::Run(&allowance()),
        )
        .expect("resolved");
        assert_eq!(target.connect_timeout, Duration::from_secs(7));
        for (alias, matches) in [("jump", true), ("other", false)] {
            let line = CommandLine {
                alias,
                ..CommandLine::default()
            };
            let hop = files
                .settle(&line, MatchExec::Run(&allowance()))
                .expect("resolved");
            assert_eq!(hop.connect_timeout == Duration::from_secs(7), matches);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_host_or_user_from_the_page_cannot_add_to_a_command() {
        let fixture = Fixture::new();
        let marker = fixture.0.join("ran");
        let touch = format!("touch {}", marker.display());
        for settings in [
            format!("Match exec \"{touch} %n %r\"\n ConnectTimeout 7\n"),
            "ProxyCommand nc %n %r\n".to_owned(),
            "RemoteCommand echo %n %r\n".to_owned(),
        ] {
            let mut config = fixture.config(&settings);
            config.ssh.allow_remote_hosts = true;
            for host in [
                "$(id)",
                "a;id",
                "-oX",
                "$(id)@remote",
                "`id`@remote",
                "-l@remote",
            ] {
                let result = resolve(
                    &config,
                    &referer(&[("host", host)]),
                    "alice",
                    None,
                    MatchExec::Run(&allowance()),
                );
                assert!(
                    matches!(
                        result,
                        Err(BackendError::Ssh(
                            SshBackendError::UnsafeCommandValue { .. }
                        ))
                    ),
                    "{settings} {host}"
                );
                assert!(!marker.exists(), "{host}");
            }
            // A signed-in visitor's `/ssh/<user>` arrives as the user itself.
            let connection = commands::Connection::default();
            assert!(
                resolve(
                    &config,
                    &connection,
                    "$(id)",
                    None,
                    MatchExec::Run(&allowance())
                )
                .is_err()
            );
        }
    }

    #[test]
    fn settings_without_effect_are_reported_and_do_not_prevent_a_connection() {
        let fixture = Fixture::new();
        let config = fixture.config("ForwardAgent yes\nLocalForward 8080 localhost:80\nGSSAPIAuthentication yes\nFutureOption yes\nServerAliveInterval 5\n");
        let files = Files::load(config.ssh.config.as_deref()).expect("parses");
        let ignored = files
            .ignored("alias")
            .expect("no commands")
            .join(" ")
            .to_lowercase();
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
        assert!(files.ignored("alias").expect("no commands").is_empty());
    }
}
