//! Offering the keys an SSH agent holds.

use russh::client::{AuthResult, Handle};
#[cfg(unix)]
use russh::keys::agent::{AgentIdentity, client::AgentClient};
use russh::keys::ssh_key::public::KeyData;
use russh::keys::{self, Certificate, HashAlg};

#[cfg(unix)]
use super::SshBackendError;
#[cfg(unix)]
use super::public_key::finishes_public_key;
use super::{BackendError, config};
use crate::services::backends::ssh::host_keys::ServerHandler;

/// Which of an agent's keys to offer.
pub(super) struct AgentOffer<'a> {
    pub agent: &'a config::Agent,
    /// The keys the settings name, offered first.
    pub selected: &'a [keys::PublicKey],
    pub only_selected: bool,
    pub certificates: &'a [Certificate],
    pub hash: Option<HashAlg>,
}

#[derive(Default)]
pub(super) struct AgentResult {
    /// The server's last answer, if anything was offered.
    pub last: Option<AuthResult>,
    /// The keys the server has answered about, which needn't be offered from a file.
    pub offered: Vec<KeyData>,
}

/// Offers an agent's keys. As with `ssh`, an agent that doesn't work is no
/// reason not to try the other ways to sign in.
#[cfg(unix)]
pub(super) async fn authenticate_agent(
    ssh: &mut Handle<ServerHandler>,
    user: &str,
    offer: &AgentOffer<'_>,
) -> Result<AgentResult, BackendError> {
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
        let mut signed = true;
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
                    signed = false;
                }
            }
        }
        if plain && signed {
            result.offered.push(key.key_data().clone());
        }
    }
    Ok(result)
}

#[cfg(not(unix))]
pub(super) async fn authenticate_agent(
    _ssh: &mut Handle<ServerHandler>,
    _user: &str,
    offer: &AgentOffer<'_>,
) -> Result<AgentResult, BackendError> {
    if matches!(offer.agent, config::Agent::Socket(_)) {
        tracing::warn!("SSH agents are only supported on Unix");
    }
    Ok(AgentResult::default())
}
