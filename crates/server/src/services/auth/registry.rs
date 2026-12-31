//! Limits on the visits kept in memory.

use std::collections::HashMap;

use tokio::sync::watch;
use tokio::time::Instant;

use super::visit::Identity;

pub(super) const MAX_SESSIONS: usize = 4096;
/// One user can't fill the registry: past this, their oldest visit ends.
const MAX_SESSIONS_PER_USER: usize = 64;

pub(super) struct Session {
    pub identity: Identity,
    pub expires_at: Instant,
    pub revoked: watch::Sender<bool>,
}

pub(super) fn cleanup(sessions: &mut HashMap<String, Session>, now: Instant) {
    sessions.retain(|_, session| {
        if session.expires_at <= now {
            session.revoked.send_replace(true);
            false
        } else {
            true
        }
    });
}

/// Makes room for one more visit by `identity`.
pub(super) fn end_oldest_visit(sessions: &mut HashMap<String, Session>, identity: &Identity) {
    let own = || {
        sessions
            .iter()
            .filter(|(_, session)| session.identity == *identity)
    };
    if own().count() < MAX_SESSIONS_PER_USER {
        return;
    }
    let oldest = own()
        .min_by_key(|(_, session)| session.expires_at)
        .map(|(token, _)| token.clone());
    if let Some(session) = oldest.and_then(|token| sessions.remove(&token)) {
        session.revoked.send_replace(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::auth::testing::{bearer, login, named, service};

    #[test]
    fn one_user_cannot_fill_the_registry_or_end_anyone_elses_visit() {
        let service = service();
        let bob = service.login(&named("bob"), None).expect("bob signs in");
        let first = login(&service);
        for _ in 0..MAX_SESSIONS_PER_USER {
            login(&service);
        }
        assert!(service.authorize(&bearer(&first.token)).is_err());
        assert!(service.authorize(&bearer(&bob.token)).is_ok());
        assert_eq!(
            service.inner.sessions.lock().expect("sessions").len(),
            MAX_SESSIONS_PER_USER + 1
        );
    }

    #[test]
    fn a_full_registry_still_lets_a_user_at_their_own_limit_replace_a_visit() {
        let service = service();
        let first = login(&service);
        for _ in 1..MAX_SESSIONS_PER_USER {
            login(&service);
        }
        let bob = service.login(&named("bob"), None).expect("bob signs in");
        {
            let mut sessions = service.inner.sessions.lock().expect("sessions");
            let identity = sessions[&bob.token].identity.clone();
            let expires_at = sessions[&bob.token].expires_at;
            for index in sessions.len()..MAX_SESSIONS {
                sessions.insert(
                    format!("filler-{index}"),
                    Session {
                        identity: identity.clone(),
                        expires_at,
                        revoked: watch::channel(false).0,
                    },
                );
            }
        }
        let latest = login(&service);
        assert!(service.authorize(&bearer(&latest.token)).is_ok());
        assert!(service.authorize(&bearer(&first.token)).is_err());
        assert!(matches!(
            service.login(&named("carol"), None),
            Err(crate::services::auth::AuthError::Full)
        ));
        assert_eq!(
            service.inner.sessions.lock().expect("sessions").len(),
            MAX_SESSIONS
        );
    }
}
