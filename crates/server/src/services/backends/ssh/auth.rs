//! Signing in to the SSH server on the live connection, asking the visitor for
//! whatever it needs, in the way the OpenSSH client does.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use russh::client::{AuthResult, Handle, KeyboardInteractiveAuthResponse, Prompt};
use russh::keys::{self, HashAlg, PrivateKeyWithHashAlg, agent::client::AgentClient};
use russh::{MethodKind, MethodSet};
use tokio::time::timeout;

use super::host_keys::ServerHandler;
use super::notices::{Notices, printable};
use super::{BackendError, SshBackendError, SshTimeoutStage, config};
use crate::services::backends::Prompter;

/// How long the server may take over one answer. It covers approving a sign-in
/// on a phone, and matches how long `sshd` allows by default. Time the visitor
/// spends typing isn't counted.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(120);
/// OpenSSH's `NumberOfPasswordPrompts`.
const MAX_PROMPTS: usize = 3;
/// Bounds a server that keeps asking for one more thing.
const MAX_STEPS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Method {
    PublicKey,
    KeyboardInteractive,
    Password,
}

impl Method {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "publickey" => Some(Self::PublicKey),
            "keyboard-interactive" => Some(Self::KeyboardInteractive),
            "password" => Some(Self::Password),
            _ => None,
        }
    }

    const fn kind(self) -> MethodKind {
        match self {
            Self::PublicKey => MethodKind::PublicKey,
            Self::KeyboardInteractive => MethodKind::KeyboardInteractive,
            Self::Password => MethodKind::Password,
        }
    }
}

pub(super) fn methods(auth: &str) -> Result<Vec<Method>, BackendError> {
    // This legacy value means no PreferredAuthentications restriction.
    if auth == "none" {
        return Ok(vec![
            Method::PublicKey,
            Method::KeyboardInteractive,
            Method::Password,
        ]);
    }
    let mut methods = Vec::new();
    for name in auth.split(',').map(str::trim) {
        let method = Method::parse(name).ok_or_else(|| {
            SshBackendError::UnsupportedAuthenticationMethod {
                method: name.to_owned(),
            }
        })?;
        if methods.contains(&method) {
            return Err(SshBackendError::DuplicateAuthenticationMethod {
                method: name.to_owned(),
            }
            .into());
        }
        methods.push(method);
    }
    Ok(methods)
}

/// The password `WeTTY` was given (`ssh.pass`). It is sent once: a server that
/// refuses it would refuse it again.
enum ServerPassword {
    Absent,
    Unused(String),
    Sent,
    Refused,
}

impl ServerPassword {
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
    password: ServerPassword,
    password_attempts: usize,
    interactive_attempts: usize,
}

impl<'a, P: Prompter> SignIn<'a, P> {
    pub(super) fn new(
        ssh: &'a mut Handle<ServerHandler>,
        prompter: &'a mut P,
        notices: &'a Notices,
        resolved: &'a config::Resolved,
        user: &'a str,
        password: Option<&str>,
    ) -> Self {
        Self {
            ssh,
            prompter,
            notices,
            resolved,
            user,
            password: password.map_or(ServerPassword::Absent, |password| {
                ServerPassword::Unused(password.to_owned())
            }),
            password_attempts: 0,
            interactive_attempts: 0,
        }
    }

    /// # Errors
    /// [`SshBackendError::PermissionDenied`] once nothing allowed is left to
    /// try, or why the exchange ended early.
    pub(super) async fn run(mut self) -> Result<(), BackendError> {
        let preferred = methods(&self.resolved.auth)?;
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
                || self.password_attempts >= MAX_PROMPTS =>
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
            self.password = ServerPassword::Refused;
        }
        Ok(Some(result))
    }

    async fn keyboard_interactive(&mut self) -> Result<Option<AuthResult>, BackendError> {
        if matches!(self.password, ServerPassword::Refused)
            || self.interactive_attempts >= MAX_PROMPTS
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
                        self.interactive_attempts = MAX_PROMPTS;
                    }
                    let result = AuthResult::Failure {
                        remaining_methods,
                        partial_success,
                    };
                    if sent_password && refused(&result) {
                        self.password = ServerPassword::Refused;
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

    /// Offers each identity in turn. `None` when there was none to offer.
    async fn public_key(&mut self) -> Result<Option<AuthResult>, BackendError> {
        let request = self.ssh.best_supported_rsa_hash();
        let hash = answer(self.prompter, self.notices, request)
            .await?
            .unwrap_or(Some(HashAlg::Sha512));
        let mut last = None;
        for (index, path) in self.resolved.identities.iter().enumerate() {
            let required = index == 0 && self.resolved.explicit_key;
            let file = path.clone();
            let identity = tokio::task::spawn_blocking(move || load_identity(&file, required))
                .await
                .map_err(SshBackendError::Join)??;
            if let Some(private) = identity.private {
                last = Some(self.offer(private, hash).await?);
                if last.as_ref().is_some_and(finishes_public_key) {
                    return Ok(last);
                }
                continue;
            }
            if let Some(public) = &identity.public {
                let agent = self.agent(hash, Some(public)).await?;
                let offered = agent.is_some();
                last = agent.or(last);
                if last.as_ref().is_some_and(finishes_public_key) {
                    return Ok(last);
                }
                if offered {
                    continue;
                }
            }
            let Some(encrypted) = identity.encrypted else {
                continue;
            };
            // Only ask for a passphrase when the server would take the key.
            if let Some(public) = identity.public {
                let hash = public.algorithm().is_rsa().then_some(hash).flatten();
                let request = probe(self.ssh, self.user, public, hash);
                if let Some(refusal) = answer(self.prompter, self.notices, request).await? {
                    last = Some(refusal);
                    if last.as_ref().is_some_and(finishes_public_key) {
                        return Ok(last);
                    }
                    continue;
                }
            }
            if let Some(private) = self.unlock(path, encrypted).await? {
                last = Some(self.offer(private, hash).await?);
                if last.as_ref().is_some_and(finishes_public_key) {
                    return Ok(last);
                }
            }
        }
        if !self.resolved.identities_only {
            last = self.agent(hash, None).await?.or(last);
        }
        Ok(last)
    }

    async fn offer(
        &mut self,
        key: keys::PrivateKey,
        hash: Option<HashAlg>,
    ) -> Result<AuthResult, BackendError> {
        let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
        let request = self.ssh.authenticate_publickey(self.user, key);
        answer(self.prompter, self.notices, request).await
    }

    /// Asks for the key's passphrase. An empty answer, or too many wrong ones,
    /// moves on without the key.
    async fn unlock(
        &mut self,
        path: &Path,
        encrypted: String,
    ) -> Result<Option<keys::PrivateKey>, BackendError> {
        let encrypted = Arc::new(encrypted);
        let prompt = format!("Enter passphrase for key '{}': ", path.display());
        for _ in 0..MAX_PROMPTS {
            let passphrase = self.ask(&prompt, false).await?;
            if passphrase.is_empty() {
                return Ok(None);
            }
            let encrypted = Arc::clone(&encrypted);
            // Deriving the key is deliberately slow.
            let unlocked = tokio::task::spawn_blocking(move || {
                keys::decode_secret_key(&encrypted, Some(&passphrase))
            })
            .await
            .map_err(SshBackendError::Join)?;
            match unlocked {
                Ok(key) => return Ok(Some(key)),
                Err(error) => tracing::debug!(%error, "couldn't unlock the SSH private key"),
            }
        }
        Ok(None)
    }

    /// Offers the agent's keys, or only `selected`. `None` when it had none.
    async fn agent(
        &mut self,
        hash: Option<HashAlg>,
        selected: Option<&keys::PublicKey>,
    ) -> Result<Option<AuthResult>, BackendError> {
        let configured = &self.resolved.agent;
        let request = authenticate_agent(self.ssh, self.user, hash, configured, selected);
        answer(self.prompter, self.notices, request).await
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
        .map_err(|source| SshBackendError::Timeout {
            stage: SshTimeoutStage::Auth,
            source,
        })?
        .map_err(|error| match error.into() {
            BackendError::Ssh(SshBackendError::Russh(
                russh::Error::RecvError | russh::Error::SendError | russh::Error::Disconnect,
            )) => SshBackendError::ConnectionClosed.into(),
            error => error,
        });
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

/// Whether to stop offering keys: one was accepted, or the server won't take
/// any more of them.
fn finishes_public_key(result: &AuthResult) -> bool {
    match result {
        AuthResult::Success => true,
        AuthResult::Failure {
            remaining_methods,
            partial_success,
        } => *partial_success || !remaining_methods.contains(&MethodKind::PublicKey),
    }
}

/// Whether a server's prompt wants the account's password, so the configured
/// one answers it. The test `sshpass` uses, limited to hidden answers.
fn asks_for_password(prompt: &Prompt) -> bool {
    !prompt.echo && prompt.prompt.contains("assword")
}

/// The server's refusal of a key, or `None` if it would take a signature.
async fn probe(
    ssh: &mut Handle<ServerHandler>,
    user: &str,
    key: keys::PublicKey,
    hash: Option<HashAlg>,
) -> Result<Option<AuthResult>, SshBackendError> {
    // An agent that has hung up: it fails when asked to sign, which only
    // happens once the server has said that it wants the key.
    let mut hung_up = AgentClient::connect(tokio::io::duplex(1).0);
    match ssh
        .authenticate_publickey_with(user, key, hash, &mut hung_up)
        .await
    {
        Ok(result) => Ok(Some(result)),
        Err(_) if ssh.is_closed() => Err(SshBackendError::ConnectionClosed),
        Err(_) => Ok(None),
    }
}

struct LoadedIdentity {
    private: Option<keys::PrivateKey>,
    public: Option<keys::PublicKey>,
    /// The key file's contents, when it needs a passphrase.
    encrypted: Option<String>,
}

fn load_identity(path: &Path, required: bool) -> Result<LoadedIdentity, SshBackendError> {
    let mut identity = LoadedIdentity {
        private: None,
        public: None,
        encrypted: None,
    };
    match config::read_file(path, "private key") {
        Ok(contents) => match keys::decode_secret_key(&contents, None) {
            Ok(private) => {
                identity.public = Some(private.public_key().clone());
                identity.private = Some(private);
            }
            Err(keys::Error::KeyIsEncrypted) => {
                // OpenSSH's own format leaves the public half readable.
                identity.public = keys::PrivateKey::from_openssh(&contents)
                    .ok()
                    .map(|key| key.public_key().clone());
                identity.encrypted = Some(contents);
            }
            Err(source) => {
                // OpenSSH also permits public-only IdentityFile entries for
                // selecting an agent identity with IdentitiesOnly.
                match keys::PublicKey::from_openssh(&contents) {
                    Ok(public) => identity.public = Some(public),
                    Err(_) => {
                        return Err(SshBackendError::PrivateKeyLoad {
                            path: path.to_owned(),
                            source,
                        });
                    }
                }
            }
        },
        Err(SshBackendError::FileInspect { source, .. })
            if !required && source.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    if identity.public.is_none() {
        let mut public_path = path.as_os_str().to_owned();
        public_path.push(".pub");
        let public_path = PathBuf::from(public_path);
        match config::read_file(&public_path, "public key") {
            Ok(contents) => {
                identity.public =
                    Some(keys::PublicKey::from_openssh(&contents).map_err(|source| {
                        SshBackendError::PublicKeyLoad {
                            path: public_path,
                            source: Box::new(source),
                        }
                    })?);
            }
            Err(SshBackendError::FileInspect { source, .. })
                if source.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(identity)
}

fn agent_identity_matches(key: &keys::PublicKey, selected: Option<&keys::PublicKey>) -> bool {
    selected.is_none_or(|selected| {
        selected.fingerprint(HashAlg::Sha256) == key.fingerprint(HashAlg::Sha256)
    })
}

#[cfg(unix)]
async fn authenticate_agent(
    ssh: &mut Handle<ServerHandler>,
    user: &str,
    hash: Option<HashAlg>,
    configured: &config::Agent,
    selected: Option<&keys::PublicKey>,
) -> Result<Option<AuthResult>, BackendError> {
    use keys::agent::AgentIdentity;

    let connection = match configured {
        config::Agent::Disabled => return Ok(None),
        config::Agent::Environment if std::env::var_os("SSH_AUTH_SOCK").is_none() => {
            return Ok(None);
        }
        config::Agent::Environment => AgentClient::connect_env().await,
        config::Agent::Socket(path) => AgentClient::connect_uds(path).await,
    };
    let mut agent = match connection {
        Ok(agent) => agent,
        Err(source) if matches!(configured, config::Agent::Socket(_)) => {
            return Err(SshBackendError::AgentOperation {
                operation: "connect",
                source: Box::new(source),
            }
            .into());
        }
        Err(error) => {
            tracing::debug!(%error, "SSH agent unavailable; continuing allowed authentication methods");
            return Ok(None);
        }
    };
    let identities = match agent.request_identities().await {
        Ok(identities) => identities,
        Err(source) if matches!(configured, config::Agent::Socket(_)) => {
            return Err(SshBackendError::AgentOperation {
                operation: "request identities",
                source: Box::new(source),
            }
            .into());
        }
        Err(error) => {
            tracing::debug!(%error, "SSH agent identities unavailable");
            return Ok(None);
        }
    };
    let mut last = None;
    for identity in identities {
        // Do not strip a certificate and pretend to authenticate with it.
        let AgentIdentity::PublicKey { key, .. } = identity else {
            continue;
        };
        if !agent_identity_matches(&key, selected) {
            continue;
        }
        let hash = key.algorithm().is_rsa().then_some(hash).flatten();
        match ssh
            .authenticate_publickey_with(user, key, hash, &mut agent)
            .await
        {
            Ok(result) => {
                last = Some(result);
                if last.as_ref().is_some_and(finishes_public_key) {
                    return Ok(last);
                }
            }
            Err(error) => {
                tracing::debug!(%error, "SSH agent signing failed; continuing allowed authentication methods");
            }
        }
    }
    Ok(last)
}

#[cfg(not(unix))]
async fn authenticate_agent(
    _ssh: &mut Handle<ServerHandler>,
    _user: &str,
    _hash: Option<HashAlg>,
    configured: &config::Agent,
    _selected: Option<&keys::PublicKey>,
) -> Result<Option<AuthResult>, BackendError> {
    if matches!(configured, config::Agent::Socket(_))
        || (matches!(configured, config::Agent::Environment)
            && std::env::var_os("SSH_AUTH_SOCK").is_some())
    {
        return Err(SshBackendError::AgentUnsupported.into());
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::super::testing::{TestFile, public_key};
    use super::*;

    #[test]
    fn authentication_method_errors_retain_the_invalid_method() {
        assert!(
            matches!(methods("hostbased"), Err(BackendError::Ssh(SshBackendError::UnsupportedAuthenticationMethod { method })) if method == "hostbased")
        );
        assert!(
            matches!(methods("password,password"), Err(BackendError::Ssh(SshBackendError::DuplicateAuthenticationMethod { method })) if method == "password")
        );
    }

    #[test]
    fn methods_keep_their_order_and_none_means_no_restriction() {
        assert_eq!(
            methods("none").expect("no restriction"),
            [
                Method::PublicKey,
                Method::KeyboardInteractive,
                Method::Password
            ]
        );
        assert_eq!(
            methods("password, publickey").expect("ordered methods"),
            [Method::Password, Method::PublicKey]
        );
    }

    #[test]
    fn configured_public_only_identity_selects_matching_agent_keys() {
        let selected = public_key(14);
        let file = TestFile::new(&selected.to_openssh().expect("public key"));
        let loaded = load_identity(&file.0, true).expect("public-only identity");
        assert!(loaded.private.is_none());
        assert!(loaded.encrypted.is_none());
        let public = loaded.public.expect("selected public key");
        assert!(agent_identity_matches(&selected, Some(&public)));
        assert!(!agent_identity_matches(&public_key(15), Some(&public)));
        assert!(agent_identity_matches(&public_key(15), None));
    }
}
