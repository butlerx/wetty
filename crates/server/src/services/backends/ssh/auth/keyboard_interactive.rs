//! Answering whatever the server asks, such as a one-time code.

use russh::client::{AuthResult, KeyboardInteractiveAuthResponse, Prompt};

use super::{
    BackendError, MAX_STEPS, Prompter, ServerPassword, SignIn, SshBackendError, answer, refused,
};
use crate::services::backends::ssh::notices::printable;

impl<P: Prompter> SignIn<'_, P> {
    pub(super) async fn keyboard_interactive(
        &mut self,
    ) -> Result<Option<AuthResult>, BackendError> {
        if matches!(self.password, ServerPassword::Refused)
            || self.interactive_attempts >= self.resolved.password_prompts
        {
            return Ok(None);
        }
        self.interactive_attempts += 1;
        let mut asked = false;
        let mut sent_password = false;
        let request = self
            .ssh
            .authenticate_keyboard_interactive_start(self.user, None);
        let mut response = answer(self.prompter, self.notices, request).await?;
        for _ in 0..MAX_STEPS {
            let (name, instructions, prompts) = match response {
                KeyboardInteractiveAuthResponse::Success => return Ok(Some(AuthResult::Success)),
                KeyboardInteractiveAuthResponse::Failure {
                    remaining_methods,
                    partial_success,
                } => {
                    if !asked {
                        self.interactive_attempts = self.resolved.password_prompts;
                    }
                    let result = AuthResult::Failure {
                        remaining_methods,
                        partial_success,
                    };
                    if sent_password && refused(&result) {
                        *self.password = ServerPassword::Refused;
                    }
                    return Ok(Some(result));
                }
                KeyboardInteractiveAuthResponse::InfoRequest {
                    name,
                    instructions,
                    prompts,
                } => (name, instructions, prompts),
            };
            for text in [name, instructions] {
                if !text.is_empty() {
                    self.notices.add(&text);
                }
            }
            self.notices.show(self.prompter)?;
            let mut answers = Vec::with_capacity(prompts.len());
            for prompt in prompts {
                asked = true;
                let configured = asks_for_password(&prompt)
                    .then(|| self.password.take())
                    .flatten();
                answers.push(if let Some(password) = configured {
                    sent_password = true;
                    password
                } else {
                    let text = format!(
                        "({}@{}) {}",
                        self.user,
                        self.resolved.host,
                        printable(&prompt.prompt)
                    );
                    self.ask(&text, prompt.echo).await?
                });
            }
            let reply = self.ssh.authenticate_keyboard_interactive_respond(answers);
            response = answer(self.prompter, self.notices, reply).await?;
        }
        Err(SshBackendError::ConnectionClosed.into())
    }
}

/// Whether a server's prompt wants the account's password, so the configured
/// one answers it. The test `sshpass` uses, limited to hidden answers.
fn asks_for_password(prompt: &Prompt) -> bool {
    !prompt.echo && prompt.prompt.contains("assword")
}
