//! The ways to sign in, as `PreferredAuthentications` names them.

use std::collections::HashSet;

use russh::MethodKind;
use strum::EnumString;

use super::{BackendError, SshBackendError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, EnumString)]
#[strum(serialize_all = "kebab-case")]
pub(crate) enum Method {
    #[strum(serialize = "publickey")]
    PublicKey,
    KeyboardInteractive,
    Password,
}

impl Method {
    pub(super) const fn kind(self) -> MethodKind {
        match self {
            Self::PublicKey => MethodKind::PublicKey,
            Self::KeyboardInteractive => MethodKind::KeyboardInteractive,
            Self::Password => MethodKind::Password,
        }
    }
}

pub(crate) fn methods(auth: &str) -> Result<Vec<Method>, BackendError> {
    // This legacy value means no PreferredAuthentications restriction.
    if auth == "none" {
        return Ok(vec![
            Method::PublicKey,
            Method::KeyboardInteractive,
            Method::Password,
        ]);
    }
    let mut seen = HashSet::new();
    let methods: Vec<Method> = auth
        .split(',')
        .map(str::trim)
        .filter_map(|name| {
            name.parse()
                .inspect_err(|_| {
                    tracing::warn!(
                        method = name,
                        "ignoring an unsupported SSH authentication method"
                    );
                })
                .ok()
        })
        .filter(|method| seen.insert(*method))
        .collect();
    if methods.is_empty() {
        return Err(SshBackendError::UnsupportedAuthenticationMethod {
            method: auth.to_owned(),
        }
        .into());
    }
    Ok(methods)
}

#[cfg(test)]
mod tests {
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
}
