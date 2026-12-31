//! Signing in to the SSH server on the live connection, asking the visitor for
//! whatever it needs, in the way the OpenSSH client does.

mod agent;
mod identities;
mod keyboard_interactive;
mod method;
mod public_key;

use std::time::Duration;

use russh::MethodSet;
use russh::client::{AuthResult, Handle};
use tokio::time::timeout;

use super::error::closed;
use super::host_keys::ServerHandler;
use super::notices::Notices;
use super::{BackendError, SshBackendError, SshTimeoutStage, config};
use crate::services::backends::Prompter;
pub(super) use method::{Method, methods};

/// How long the server may take over one answer. It covers approving a sign-in
/// on a phone, and matches how long `sshd` allows by default. Time the visitor
/// spends typing isn't counted.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(120);
/// Bounds a server that keeps asking for one more thing.
const MAX_STEPS: usize = 64;

/// The password `WeTTY` was given (`ssh.pass`). It is sent once: a server that
/// refuses it would refuse it again. The servers of one route share it.
pub(super) enum ServerPassword {
    Absent,
    Unused(String),
    Sent,
    Refused,
}

impl ServerPassword {
    pub(super) fn new(password: Option<&str>) -> Self {
        password.map_or(Self::Absent, |password| Self::Unused(password.to_owned()))
    }

    fn take(&mut self) -> Option<String> {
        match std::mem::replace(self, Self::Sent) {
            Self::Unused(password) => Some(password),
            other => {
                *self = other;
                None
            }
        }
    }
}

/// One sign-in, from the first request to success or refusal.
pub(super) struct SignIn<'a, P> {
    ssh: &'a mut Handle<ServerHandler>,
    prompter: &'a mut P,
    notices: &'a Notices,
    resolved: &'a config::Resolved,
    user: &'a str,
    password: &'a mut ServerPassword,
    password_attempts: usize,
    interactive_attempts: usize,
}

impl<'a, P: Prompter> SignIn<'a, P> {
    pub(super) fn new(
        ssh: &'a mut Handle<ServerHandler>,
        prompter: &'a mut P,
        notices: &'a Notices,
        resolved: &'a config::Resolved,
        password: &'a mut ServerPassword,
    ) -> Self {
        Self {
            ssh,
            prompter,
            notices,
            resolved,
            user: &resolved.user,
            password,
            password_attempts: 0,
            interactive_attempts: 0,
        }
    }

    /// # Errors
    /// [`SshBackendError::PermissionDenied`] once nothing allowed is left to
    /// try, or why the exchange ended early.
    pub(super) async fn run(mut self) -> Result<(), BackendError> {
        let preferred = &self.resolved.methods;
        // Asks which methods the server accepts, as OpenSSH does.
        let first = self.ssh.authenticate_none(self.user);
        let mut result = answer(self.prompter, self.notices, first).await?;
        let mut spent = Vec::new();
        let mut remaining = MethodSet::empty();
        for _ in 0..MAX_STEPS {
            match result {
                AuthResult::Success => return Ok(()),
                AuthResult::Failure {
                    remaining_methods,
                    partial_success,
                } => {
                    if remaining_methods.is_empty() {
                        return Err(SshBackendError::ConnectionClosed.into());
                    }
                    remaining = remaining_methods;
                    // The server wants a second factor: anything may be next.
                    if partial_success {
                        spent.clear();
                    }
                }
            }
            result =
                loop {
                    let Some(method) = preferred.iter().copied().find(|method| {
                        remaining.contains(&method.kind()) && !spent.contains(method)
                    }) else {
                        return Err(self.denied(&remaining));
                    };
                    let tried = match method {
                        Method::PublicKey => {
                            spent.push(method);
                            self.public_key().await?
                        }
                        Method::KeyboardInteractive => self.keyboard_interactive().await?,
                        Method::Password => self.password().await?,
                    };
                    match tried {
                        Some(result) => break result,
                        None if !spent.contains(&method) => spent.push(method),
                        None => {}
                    }
                };
        }
        Err(self.denied(&remaining))
    }

    fn denied(&self, remaining: &MethodSet) -> BackendError {
        SshBackendError::PermissionDenied {
            user: self.user.to_owned(),
            host: self.resolved.host.clone(),
            methods: remaining
                .iter()
                .map(<&'static str>::from)
                .collect::<Vec<_>>()
                .join(","),
        }
        .into()
    }

    async fn ask(&mut self, prompt: &str, echo: bool) -> Result<String, BackendError> {
        let typed = self.prompter.ask(prompt, echo).await?;
        if self.ssh.is_closed() {
            return Err(SshBackendError::ConnectionClosed.into());
        }
        Ok(typed)
    }

    async fn password(&mut self) -> Result<Option<AuthResult>, BackendError> {
        let configured = self.password.take();
        let from_server = configured.is_some();
        let password = match configured {
            Some(password) => password,
            None if matches!(self.password, ServerPassword::Refused)
                || self.password_attempts >= self.resolved.password_prompts =>
            {
                return Ok(None);
            }
            None => {
                if self.password_attempts > 0 {
                    self.prompter
                        .show("Permission denied, please try again.\r\n")?;
                }
                self.password_attempts += 1;
                let prompt = format!("{}@{}'s password: ", self.user, self.resolved.host);
                self.ask(&prompt, false).await?
            }
        };
        let request = self.ssh.authenticate_password(self.user, password);
        let result = answer(self.prompter, self.notices, request).await?;
        if from_server && refused(&result) {
            *self.password = ServerPassword::Refused;
        }
        Ok(Some(result))
    }
}

/// Waits for the server while still noticing that the visitor has left, then
/// shows whatever the server sent with its answer.
async fn answer<P: Prompter, T: Send, E: Into<BackendError> + Send>(
    prompter: &mut P,
    notices: &Notices,
    request: impl Future<Output = Result<T, E>> + Send,
) -> Result<T, BackendError> {
    let result = prompter
        .attend(timeout(ANSWER_TIMEOUT, request))
        .await?
        .map_err(|_| SshBackendError::Timeout {
            stage: SshTimeoutStage::Auth,
        })?
        .map_err(|error| closed(error.into()));
    notices.show(prompter)?;
    result
}

fn refused(result: &AuthResult) -> bool {
    matches!(
        result,
        AuthResult::Failure {
            partial_success: false,
            ..
        }
    )
}
