//! Offering keys: the agent's, then those in files.

use std::path::Path;
use std::sync::Arc;

use russh::MethodKind;
use russh::client::{AuthResult, Handle};
use russh::keys::{self, Certificate, HashAlg, PrivateKeyWithHashAlg, agent::client::AgentClient};

use super::agent::{AgentOffer, AgentResult, authenticate_agent};
use super::identities::{load_certificates, load_identities};
use super::{BackendError, Prompter, SignIn, SshBackendError, answer};
use crate::services::backends::ssh::host_keys::ServerHandler;

/// How many passphrases may be tried for one key.
const MAX_PASSPHRASES: usize = 3;

impl<P: Prompter> SignIn<'_, P> {
    /// Offers keys in OpenSSH's order: the agent's, those named in the
    /// settings first, then the rest of the key files. `None` when there was
    /// none to offer.
    pub(super) async fn public_key(&mut self) -> Result<Option<AuthResult>, BackendError> {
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
                (None, None) => {
                    if let Some(refused) = &identity.refused {
                        self.notices.add(refused);
                        self.notices.show(self.prompter)?;
                    }
                    continue;
                }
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

/// Whether to stop offering keys: one was accepted, or the server won't take
/// any more of them.
pub(super) fn finishes_public_key(result: &AuthResult) -> bool {
    match result {
        AuthResult::Success => true,
        AuthResult::Failure {
            remaining_methods,
            partial_success,
        } => *partial_success || !remaining_methods.contains(&MethodKind::PublicKey),
    }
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
