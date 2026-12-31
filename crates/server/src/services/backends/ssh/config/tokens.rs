//! The `%` tokens, `${VARIABLES}` and `~` in a setting.

use std::path::PathBuf;

use super::files::local_user;
use super::{BackendError, SshBackendError};
use crate::services::backends::ssh::paths::configured_path;

/// What the `%` tokens in a setting stand for.
pub(super) struct Names<'a> {
    pub alias: &'a str,
    pub host: &'a str,
    pub port: u16,
    pub user: &'a str,
    pub key: &'a str,
}

impl Names<'_> {
    pub fn expand(&self, value: &str) -> Result<String, BackendError> {
        self.replace(value, |_| true)
    }

    /// Expands tokens in a command line for a shell. The host and username may
    /// be the browser's choice, so only ones a shell reads literally go in.
    pub fn command(&self, value: &str) -> Result<String, BackendError> {
        self.replace(value, is_shell_safe)
    }

    fn replace(&self, value: &str, allowed: fn(&str) -> bool) -> Result<String, BackendError> {
        let checked = |name: &str| {
            allowed(name).then(|| name.to_owned()).ok_or_else(|| {
                SshBackendError::UnsafeCommandValue {
                    value: name.to_owned(),
                }
            })
        };
        let mut result = String::new();
        let mut chars = value.chars();
        while let Some(c) = chars.next() {
            if c != '%' {
                result.push(c);
                continue;
            }
            match chars.next() {
                Some('%') => result.push('%'),
                Some('h') => result.push_str(&checked(self.host)?),
                Some('k') => result.push_str(&checked(self.key)?),
                Some('n') => result.push_str(&checked(self.alias)?),
                Some('p') => result.push_str(&self.port.to_string()),
                Some('r') => result.push_str(&checked(self.user)?),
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
    pub fn path(&self, value: &str) -> Result<PathBuf, BackendError> {
        let value = expand_variables(&self.expand(value)?)?;
        if value.starts_with('~') && value != "~" && !value.starts_with("~/") {
            return Err(SshBackendError::OtherHome { value }.into());
        }
        configured_path(&value)
    }
}

/// Whether a shell reads `value` as part of one plain word, and the program it
/// starts can't take it for an option.
fn is_shell_safe(value: &str) -> bool {
    !value.starts_with('-')
        && !value.ends_with('\\')
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || "._-@:+,=/\\".contains(c))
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::super::Agent;
    use super::super::testing::{Fixture, attempt, paths, resolved};
    use super::*;

    #[test]
    fn only_plain_words_go_into_a_command() {
        for value in ["host.example", "::1", "CORP\\bob", "a.b_c-d@x", ""] {
            assert!(is_shell_safe(value), "{value}");
        }
        for value in [
            "$(id)", "`id`", "a;id", "a b", "a|b", "a'b", "-oX", "a\\", "~a", "*",
        ] {
            assert!(!is_shell_safe(value), "{value}");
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
}
