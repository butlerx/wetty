//! Requests to an account's Rex server, each with a time limit.

use std::time::Duration;

use rex::Client;
use rex::api::session;

use super::error::RexError;
use crate::error::describe;

const RPC_TIMEOUT: Duration = Duration::from_secs(30);

/// Why an account's Rex server can't be used. For the log only.
#[derive(Debug, thiserror::Error)]
pub(super) enum ConnectError {
    #[error("it didn't answer within {} seconds", RPC_TIMEOUT.as_secs())]
    Timeout,
    #[error(transparent)]
    Rex(#[from] rex::Error),
    #[error("it runs as {0:?}: check server.rex.userSockets")]
    OtherAccount(Option<String>),
}

impl ConnectError {
    /// Logs the details, and gives the browser what it may see.
    pub fn report(self, account: &str) -> RexError {
        tracing::warn!(
            account,
            error = describe(&self),
            "couldn't connect to the account's Rex server"
        );
        match self {
            Self::Rex(error) => error.into(),
            Self::Timeout | Self::OtherAccount(_) => RexError::Connection,
        }
    }
}

/// Waits for one step of connecting to `account`'s Rex server.
pub(super) async fn connecting<T>(
    account: &str,
    step: impl Future<Output = Result<T, rex::Error>>,
) -> Result<T, RexError> {
    tokio::time::timeout(RPC_TIMEOUT, step)
        .await
        .map_err(|_| ConnectError::Timeout)
        .and_then(|result| result.map_err(ConnectError::from))
        .map_err(|error| error.report(account))
}

pub(super) async fn timed<T>(
    future: impl Future<Output = Result<T, rex::Error>>,
) -> Result<T, RexError> {
    tokio::time::timeout(RPC_TIMEOUT, future)
        .await
        .map_err(|_| RexError::Connection)?
        .map_err(Into::into)
}

/// Attaches this client to a session, as Rex wants before it is used.
pub(super) async fn attach(client: &Client, id: &str) -> Result<session::attach::Output, RexError> {
    timed(client.call(session::Attach {
        session_id: id.to_owned(),
    }))
    .await
}
