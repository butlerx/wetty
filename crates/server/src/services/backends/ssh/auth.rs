//! Signing in to the SSH server on the live connection, asking the visitor for
//! whatever it needs, in the way the OpenSSH client does.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use russh::client::{AuthResult, Handle, KeyboardInteractiveAuthResponse, Prompt};
use russh::keys::ssh_key::public::KeyData;
use russh::keys::{self, Certificate, HashAlg, PrivateKeyWithHashAlg, agent::client::AgentClient};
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
/// How many passphrases may be tried for one key.
const MAX_PASSPHRASES: usize = 3;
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
        match Method::parse(name) {
            Some(method) if !methods.contains(&method) => methods.push(method),
            Some(_) => {}
            None => tracing::warn!(
                method = name,
                "ignoring an unsupported SSH authentication method"
            ),
        }
    }
    if methods.is_empty() {
        return Err(SshBackendError::UnsupportedAuthenticationMethod {
            method: auth.to_owned(),
        }
        .into());
    }
    Ok(methods)
}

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

    async fn keyboard_interactive(&mut self) -> Result<Option<AuthResult>, BackendError> {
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

    /// Offers keys in OpenSSH's order: the agent's, those named in the
    /// settings first, then the rest of the key files. `None` when there was
    /// none to offer.
    async fn public_key(&mut self) -> Result<Option<AuthResult>, BackendError> {
        let request = self.ssh.best_supported_rsa_hash();
        let hash = answer(self.prompter, self.notices, request)
            .await?
            .unwrap_or(Some(HashAlg::Sha512));
        let resolved = self.resolved.clone();
        let (identities, certificates) = tokio::task::spawn_blocking(move || {
            (load_identities(&resolved), load_certificates(&resolved))
        })
        .await
        .map_err(SshBackendError::Join)?;
        let identities: Vec<_> = identities
            .into_iter()
            .filter_map(|identity| match identity {
                Ok(identity) => Some(identity),
                Err(notice) => {
                    self.notices.add(&notice);
                    None
                }
            })
            .collect();
        self.notices.show(self.prompter)?;

        let selected: Vec<_> = identities
            .iter()
            .filter_map(|identity| identity.public.clone())
            .collect();
        let offer = AgentOffer {
            agent: &self.resolved.agent,
            selected: &selected,
            only_selected: self.resolved.identities_only,
            certificates: &certificates,
            hash,
        };
        let request = authenticate_agent(self.ssh, self.user, &offer);
        let AgentResult { mut last, offered } =
            answer(self.prompter, self.notices, request).await?;
        if last.as_ref().is_some_and(finishes_public_key) {
            return Ok(last);
        }

        for identity in identities {
            if identity
                .public
                .as_ref()
                .is_some_and(|key| offered.contains(key.key_data()))
            {
                continue;
            }
            let private = match (identity.private, identity.encrypted) {
                (Some(private), _) => private,
                (None, Some(encrypted)) => {
                    // Only ask for a passphrase when the server would take the key.
                    if let Some(public) = identity.public
                        && !certificates
                            .iter()
                            .any(|it| it.public_key() == public.key_data())
                    {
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
                    match self.unlock(&identity.path, encrypted).await? {
                        Some(private) => private,
                        None => continue,
                    }
                }
                (None, None) => continue,
            };
            last = Some(self.offer(private, &certificates, hash).await?);
            if last.as_ref().is_some_and(finishes_public_key) {
                return Ok(last);
            }
        }
        Ok(last)
    }

    /// Offers a key: with each certificate for it, then on its own.
    async fn offer(
        &mut self,
        key: keys::PrivateKey,
        certificates: &[Certificate],
        hash: Option<HashAlg>,
    ) -> Result<AuthResult, BackendError> {
        let key = Arc::new(key);
        for certificate in certificates {
            if certificate.public_key() != key.public_key().key_data() {
                continue;
            }
            let signer = PrivateKeyWithHashAlg::new(Arc::clone(&key), hash);
            let request =
                self.ssh
                    .authenticate_openssh_cert(self.user, signer, certificate.clone());
            let result = answer(self.prompter, self.notices, request).await?;
            if finishes_public_key(&result) {
                return Ok(result);
            }
        }
        let key = PrivateKeyWithHashAlg::new(key, hash);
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
        for _ in 0..MAX_PASSPHRASES {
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
        .map_err(|error| super::closed(error.into()));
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
    path: PathBuf,
    private: Option<keys::PrivateKey>,
    public: Option<keys::PublicKey>,
    /// The key file's contents, when it needs a passphrase.
    encrypted: Option<String>,
}

/// Every key file that can be used, or what to tell the visitor about one that
/// can't, in the words of `ssh`. A usual key that isn't there says nothing.
fn load_identities(resolved: &config::Resolved) -> Vec<Result<LoadedIdentity, String>> {
    resolved
        .identities
        .iter()
        .filter_map(|identity| {
            let path = identity.path.display();
            match load_identity(&identity.path) {
                Ok(loaded) => Some(Ok(loaded)),
                Err(error) => {
                    tracing::debug!(%path, %error, "couldn't load an SSH key");
                    match (&error, identity.source) {
                        (_, config::Source::Usual) => None,
                        (
                            SshBackendError::FileInspect { source, .. }
                            | SshBackendError::FileRead { source, .. },
                            named,
                        ) => {
                            let reason = super::reason(source);
                            Some(Err(match named {
                                config::Source::Operator => {
                                    format!(
                                        "Warning: Identity file {path} not accessible: {reason}."
                                    )
                                }
                                _ => format!("no such identity: {path}: {reason}"),
                            }))
                        }
                        (SshBackendError::PrivateKeyLoad { .. }, _) => {
                            Some(Err(format!("Load key \"{path}\": invalid format")))
                        }
                        (error, _) => Some(Err(format!("Load key \"{path}\": {error}"))),
                    }
                }
            }
        })
        .collect()
}

fn load_identity(path: &Path) -> Result<LoadedIdentity, SshBackendError> {
    let mut identity = LoadedIdentity {
        path: path.to_owned(),
        private: None,
        public: None,
        encrypted: None,
    };
    let mut missing = None;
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
                let public = keys::PublicKey::from_openssh(&contents).map_err(|_| {
                    SshBackendError::PrivateKeyLoad {
                        path: path.to_owned(),
                        source,
                    }
                })?;
                identity.public = Some(public);
            }
        },
        // The agent may hold it, and its public half says which it is.
        Err(error) => missing = Some(error),
    }
    if identity.public.is_none() {
        identity.public = read_beside(path, ".pub")
            .and_then(|contents| keys::PublicKey::from_openssh(&contents).ok());
    }
    match missing {
        Some(error) if identity.public.is_none() => Err(error),
        _ => Ok(identity),
    }
}

/// The certificates the settings name, and those beside each key file.
fn load_certificates(resolved: &config::Resolved) -> Vec<Certificate> {
    let named = resolved.certificates.iter().filter_map(|path| {
        config::read_file(path, "certificate")
            .inspect_err(|error| tracing::warn!(%error, "couldn't read an SSH certificate"))
            .ok()
    });
    let beside = resolved
        .identities
        .iter()
        .filter_map(|identity| read_beside(&identity.path, "-cert.pub"));
    named
        .chain(beside)
        .filter_map(|contents| {
            Certificate::from_openssh(contents.trim())
                .inspect_err(|error| tracing::warn!(%error, "couldn't load an SSH certificate"))
                .ok()
        })
        .collect()
}

/// The contents of the file named like `path` with `suffix` added, if any.
fn read_beside(path: &Path, suffix: &str) -> Option<String> {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    config::read_file(Path::new(&name), "public key").ok()
}

/// Which of an agent's keys to offer.
struct AgentOffer<'a> {
    agent: &'a config::Agent,
    /// The keys the settings name, offered first.
    selected: &'a [keys::PublicKey],
    only_selected: bool,
    certificates: &'a [Certificate],
    hash: Option<HashAlg>,
}

#[derive(Default)]
struct AgentResult {
    /// The server's last answer, if anything was offered.
    last: Option<AuthResult>,
    offered: Vec<KeyData>,
}

/// Offers an agent's keys. As with `ssh`, an agent that doesn't work is no
/// reason not to try the other ways to sign in.
#[cfg(unix)]
async fn authenticate_agent(
    ssh: &mut Handle<ServerHandler>,
    user: &str,
    offer: &AgentOffer<'_>,
) -> Result<AgentResult, BackendError> {
    use keys::agent::AgentIdentity;

    let mut result = AgentResult::default();
    let connection = match offer.agent {
        config::Agent::Disabled => return Ok(result),
        config::Agent::Environment if std::env::var_os("SSH_AUTH_SOCK").is_none() => {
            return Ok(result);
        }
        config::Agent::Environment => AgentClient::connect_env().await,
        config::Agent::Socket(path) => AgentClient::connect_uds(path).await,
    };
    let mut agent = match connection {
        Ok(agent) => agent,
        Err(error) => {
            tracing::warn!(%error, "couldn't connect to the SSH agent");
            return Ok(result);
        }
    };
    let identities = match agent.request_identities().await {
        Ok(identities) => identities,
        Err(error) => {
            tracing::warn!(%error, "couldn't list the SSH agent's keys");
            return Ok(result);
        }
    };
    let mut ranked: Vec<_> = identities
        .into_iter()
        .map(|identity| match identity {
            AgentIdentity::PublicKey { key, .. } => (key, None),
            AgentIdentity::Certificate { certificate, .. } => (
                keys::PublicKey::from(certificate.public_key().clone()),
                Some(certificate),
            ),
        })
        .map(|(key, certificate)| {
            let rank = offer
                .selected
                .iter()
                .position(|selected| selected.key_data() == key.key_data());
            (rank.unwrap_or(usize::MAX), key, certificate)
        })
        .filter(|(rank, ..)| !offer.only_selected || *rank != usize::MAX)
        .collect();
    ranked.sort_by_key(|(rank, ..)| *rank);

    for (_, key, own) in ranked {
        let hash = key.algorithm().is_rsa().then_some(offer.hash).flatten();
        let plain = own.is_none();
        let beside = offer
            .certificates
            .iter()
            .filter(|certificate| plain && certificate.public_key() == key.key_data())
            .cloned();
        let attempts = own
            .into_iter()
            .chain(beside)
            .map(Some)
            .chain(plain.then_some(None));
        for certificate in attempts {
            let answer = match certificate {
                Some(certificate) => {
                    ssh.authenticate_certificate_with(user, certificate, hash, &mut agent)
                        .await
                }
                None => {
                    ssh.authenticate_publickey_with(user, key.clone(), hash, &mut agent)
                        .await
                }
            };
            match answer {
                Ok(answer) => {
                    let finished = finishes_public_key(&answer);
                    result.last = Some(answer);
                    if finished {
                        return Ok(result);
                    }
                }
                Err(_) if ssh.is_closed() => return Err(SshBackendError::ConnectionClosed.into()),
                Err(error) => {
                    tracing::debug!(%error, "the SSH agent couldn't sign; trying the next key");
                }
            }
        }
        if plain {
            result.offered.push(key.key_data().clone());
        }
    }
    Ok(result)
}

#[cfg(not(unix))]
async fn authenticate_agent(
    _ssh: &mut Handle<ServerHandler>,
    _user: &str,
    offer: &AgentOffer<'_>,
) -> Result<AgentResult, BackendError> {
    if matches!(offer.agent, config::Agent::Socket(_)) {
        tracing::warn!("SSH agents are only supported on Unix");
    }
    Ok(AgentResult::default())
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
        assert_eq!(
            methods("password,hostbased,password").expect("one is usable"),
            [Method::Password]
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
    fn a_public_key_alone_names_one_of_the_agents_keys() {
        let selected = public_key(14);
        let file = TestFile::new(&selected.to_openssh().expect("public key"));
        let loaded = load_identity(&file.0).expect("public-only identity");
        assert!(loaded.private.is_none());
        assert!(loaded.encrypted.is_none());
        let public = loaded.public.expect("selected public key");
        assert_eq!(public.key_data(), selected.key_data());
    }
}
