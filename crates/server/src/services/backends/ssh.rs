//! In-process SSH terminals, signed in to the way the OpenSSH client would.

mod algorithms;
mod auth;
mod config;
mod error;
mod exec;
mod host_keys;
mod notices;
mod paths;
mod patterns;
mod route;
mod terminal;
#[cfg(test)]
mod testing;

use std::io;

use tokio::time::timeout;

use super::{BackendError, Prompter, Spawned};
use crate::config::{CommandConfig, Secret};
use crate::services::commands;
use auth::{ServerPassword, SignIn};
use config::MatchExec;
use error::reason;
pub use error::{ChangedHostKey, SshBackendError, SshTimeoutStage};
use host_keys::HostKeyPolicy;
use notices::Notices;

const WINDOW_SIZE: u32 = 256 * 1024;

/// Checks the SSH settings, and warns the operator about risky or unused ones.
///
/// # Errors
/// Returns why connections to the configured host will fail.
pub fn validate(config: &CommandConfig) -> Result<(), BackendError> {
    let connection = commands::Connection::default();
    let user = config.ssh.user.as_deref().filter(|user| !user.is_empty());
    let (files, resolved) = config::resolve(
        config,
        &connection,
        user.unwrap_or("wetty"),
        None,
        MatchExec::Skip,
    )?;
    let ignored = files.ignored(&config.ssh.host)?;
    route::plan(&files, resolved.clone(), MatchExec::Skip)?;
    if !ignored.is_empty() {
        tracing::warn!(
            settings = ignored.join(", "),
            "some settings in the SSH configuration have no effect in WeTTY"
        );
    }
    if resolved.policy == HostKeyPolicy::Off {
        tracing::warn!(
            "SSH host keys are not checked: anyone able to intercept a connection can read its passwords. Unset ssh.knownHosts to remember each host's first key"
        );
    }
    Ok(())
}

/// The account to sign in as, or `None` to ask the browser for one.
///
/// # Errors
/// Returns typed SSH config, policy, or destination errors.
pub async fn configured_user(
    config: &CommandConfig,
    connection: &commands::Connection,
) -> Result<Option<String>, BackendError> {
    let (config, connection) = (config.clone(), connection.clone());
    // Reads files, and may run the operator's `Match exec` commands.
    tokio::task::spawn_blocking(move || config::user(&config, &connection))
        .await
        .map_err(SshBackendError::Join)?
}

/// Connect, authenticate and wait for both PTY and shell/exec acceptance before
/// returning a terminal. `prompter` asks the visitor for passwords, codes and
/// passphrases; answers are kept only until they are sent.
///
/// # Errors
/// Returns [`BackendError`] if configuration, host trust, authentication, or remote PTY setup fails.
pub async fn spawn(
    config: &CommandConfig,
    connection: &commands::Connection,
    user: &str,
    prompter: &mut impl Prompter,
) -> Result<Spawned, BackendError> {
    let command = exec::requested(config, connection);
    let route = {
        let (config, connection) = (config.clone(), connection.clone());
        let (user, command) = (user.to_owned(), command.clone());
        prompter
            .attend(tokio::task::spawn_blocking(move || {
                let (files, target) = config::resolve(
                    &config,
                    &connection,
                    &user,
                    command.as_deref(),
                    MatchExec::Run,
                )?;
                route::plan(&files, target, MatchExec::Run)
            }))
            .await?
            .map_err(SshBackendError::Join)??
    };
    let notices = Notices::default();
    let mut route = route;
    if let Some(target) = route.last_mut() {
        drop_missing_key(target, &notices);
        notices.show(prompter)?;
    }
    let mut password = ServerPassword::new(config.ssh.pass.as_ref().map(Secret::expose));
    let mut withheld = ServerPassword::Absent;
    let mut reached = None;
    for hop in &route {
        let connected = prompter
            .attend(timeout(
                hop.connect_timeout,
                Box::pin(route::connect(hop, reached.take(), &notices)),
            ))
            .await?;
        notices.show(prompter)?;
        let mut connected = connected.map_err(|_| SshBackendError::ConnectSocket {
            host: hop.host.clone(),
            port: hop.port,
            source: io::Error::new(io::ErrorKind::TimedOut, "Connection timed out"),
        })??;
        let sign_in = SignIn::new(
            &mut connected.handle,
            prompter,
            &notices,
            hop,
            if hop.takes_server_password {
                &mut password
            } else {
                &mut withheld
            },
        );
        if let Err(error) = Box::pin(sign_in.run()).await {
            connected.disconnect().await;
            return Err(error);
        }
        reached = Some(connected);
    }
    // A route always ends at its destination.
    let (Some(ssh), Some(target)) = (reached, route.last()) else {
        return Err(SshBackendError::ConnectionClosed.into());
    };
    let command = command.or_else(|| target.command.clone());
    terminal::open(ssh, target, command, prompter.size()).await
}

/// Says so at once when `ssh.key` isn't there, whether or not it is needed,
/// and goes on without it.
fn drop_missing_key(target: &mut config::Resolved, notices: &Notices) {
    target.identities.retain(|identity| {
        if identity.source != config::Source::Operator {
            return true;
        }
        std::fs::metadata(&identity.path)
            .inspect_err(|error| {
                notices.add(&format!(
                    "Warning: Identity file {} not accessible: {}.",
                    identity.path.display(),
                    reason(error)
                ));
            })
            .is_ok()
    });
}

#[cfg(test)]
mod tests {
    use super::testing::{TestFile, config};
    use super::*;

    #[test]
    fn methods_ssh_would_skip_are_skipped_and_nothing_usable_is_an_error() {
        for (auth, usable) in [
            ("password", true),
            ("publickey,keyboard-interactive,password", true),
            ("none", true),
            ("gssapi-with-mic,password", true),
            ("password,password", true),
            ("", false),
            ("hostbased", false),
        ] {
            let mut config = config();
            config.ssh.auth = auth.into();
            assert_eq!(validate(&config).is_ok(), usable, "{auth}");
        }
    }

    #[test]
    fn validation_reports_missing_config_files_instead_of_ignoring_them() {
        let file = TestFile::new("");
        let path = file.0.clone();
        drop(file);
        let mut config = config();
        config.ssh.config = Some(path.to_string_lossy().into_owned());
        assert!(
            matches!(validate(&config), Err(BackendError::Ssh(SshBackendError::ConfigRead { path: actual, source }))
            if actual == path && source.kind() == io::ErrorKind::NotFound)
        );
        config.ssh.config = Some(String::new());
        assert!(matches!(
            validate(&config),
            Err(BackendError::Ssh(SshBackendError::EmptyPath))
        ));
    }

    #[test]
    fn an_empty_known_hosts_path_is_refused() {
        let mut config = config();
        config.ssh.known_hosts = Some(String::new());
        assert!(matches!(
            validate(&config),
            Err(BackendError::Ssh(SshBackendError::EmptyPath))
        ));
    }
}
