//! [`Error`]: what stops the server from starting or serving.

use std::error::Error as StdError;
use std::io;
use std::iter::successors;
use std::path::PathBuf;

use crate::config::ConfigError;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error("couldn't listen on {address}")]
    Bind {
        address: String,
        #[source]
        source: io::Error,
    },
    #[error("couldn't use the SSL certificate {cert:?} with the key {key:?}")]
    Tls {
        cert: PathBuf,
        key: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("couldn't install the metrics recorder")]
    Metrics(#[from] metrics_exporter_prometheus::BuildError),
    #[error("the server stopped unexpectedly")]
    Serve(#[source] io::Error),
}

/// An error and its causes as one line, for the operator. A cause that the
/// text before it already includes isn't repeated.
#[must_use]
pub fn describe(error: &(dyn StdError + 'static)) -> String {
    successors(error.source(), |&error| error.source())
        .map(ToString::to_string)
        .fold(error.to_string(), |text, cause| {
            // An OS error may be quoted without Rust's "(os error 2)".
            let quoted = cause.split(" (os error ").next().unwrap_or(&cause);
            if text.contains(quoted) {
                text
            } else {
                format!("{text}: {cause}")
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::auth::AuthConfigError;

    #[test]
    fn wrapped_errors_are_described_once_with_every_cause() {
        let wrapped = Error::from(ConfigError::from(AuthConfigError::InvalidSessionTimeout));
        assert_eq!(
            describe(&wrapped),
            AuthConfigError::InvalidSessionTimeout.to_string()
        );

        let refused = io::Error::from_raw_os_error(libc::EACCES);
        let bind = Error::Bind {
            address: "/run/wetty.sock".into(),
            source: refused,
        };
        assert!(
            describe(&bind).starts_with("couldn't listen on /run/wetty.sock: Permission denied")
        );
    }

    #[test]
    fn a_cause_quoted_without_its_os_code_is_not_repeated() {
        #[derive(Debug, thiserror::Error)]
        #[error("connect: Permission denied")]
        struct Quoted(#[source] io::Error);

        let error = Quoted(io::Error::from_raw_os_error(libc::EACCES));
        assert_eq!(describe(&error), "connect: Permission denied");
    }
}
