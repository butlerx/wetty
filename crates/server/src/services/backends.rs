//! Common terminal I/O. Only the PTY implementation owns a local child process.

use tokio::sync::{mpsc, oneshot, watch};

use crate::models::{Dimensions, SessionEnd};
use crate::services::terminals::{self, EnvSplit, InputDropped, SpawnError};

pub mod ssh;

/// Talks to the visitor while a terminal is being opened.
pub trait Prompter: Send {
    /// Shows text as it is.
    ///
    /// # Errors
    /// The [`SessionEnd`] if the visitor has left.
    fn show(&mut self, text: &str) -> Result<(), SessionEnd>;

    /// Shows `prompt` and returns the line typed after it, showing what is
    /// typed only if `echo` is set. Anything typed earlier is discarded.
    ///
    /// # Errors
    /// The [`SessionEnd`] if the visitor leaves or gives up.
    fn ask(
        &mut self,
        prompt: &str,
        echo: bool,
    ) -> impl Future<Output = Result<String, SessionEnd>> + Send;

    /// Waits for `work`, dropping it if the visitor leaves or gives up first.
    ///
    /// # Errors
    /// The [`SessionEnd`] if they do.
    fn attend<T: Send>(
        &mut self,
        work: impl Future<Output = T> + Send,
    ) -> impl Future<Output = Result<T, SessionEnd>> + Send;
}

/// A terminal and its output/exit streams, regardless of backend.
pub struct Spawned {
    pub terminal: Terminal,
    pub output: mpsc::Receiver<String>,
    pub exit: oneshot::Receiver<u32>,
}

impl From<terminals::Spawned> for Spawned {
    fn from(value: terminals::Spawned) -> Self {
        Self {
            terminal: Terminal::Pty(value.terminal),
            output: value.output,
            exit: value.exit,
        }
    }
}

pub enum Terminal {
    Pty(terminals::Terminal),
    Remote(RemoteTerminal),
}

impl Terminal {
    /// Compatibility entry point for local PTY tests and command execution.
    ///
    /// # Errors
    /// Returns [`SpawnError`] if the local PTY or program cannot be started.
    pub async fn spawn(args: Vec<String>, split: EnvSplit) -> Result<Spawned, SpawnError> {
        terminals::Terminal::spawn(args, split)
            .await
            .map(Into::into)
    }

    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        match self {
            Self::Pty(terminal) => terminal.pid(),
            Self::Remote(_) => None,
        }
    }

    /// Queues terminal input.
    ///
    /// # Errors
    /// Returns [`InputDropped`] if the input queue is closed or full.
    pub fn write(&self, bytes: Vec<u8>) -> Result<(), InputDropped> {
        match self {
            Self::Pty(terminal) => terminal.write(bytes),
            Self::Remote(terminal) => terminal
                .input
                .try_send(RemoteInput::Bytes(bytes))
                .map_err(|_| InputDropped),
        }
    }

    pub fn resize(&self, dimensions: Dimensions) {
        match self {
            Self::Pty(terminal) => terminal.resize(dimensions),
            Self::Remote(terminal) => {
                if terminal
                    .input
                    .try_send(RemoteInput::Resize(dimensions))
                    .is_err()
                {
                    tracing::debug!("remote terminal resize queue is full or closed");
                }
            }
        }
    }

    pub fn pause(&self) {
        match self {
            Self::Pty(terminal) => terminal.pause(),
            Self::Remote(terminal) => {
                terminal.paused.send_replace(true);
            }
        }
    }

    pub fn resume(&self) {
        match self {
            Self::Pty(terminal) => terminal.resume(),
            Self::Remote(terminal) => {
                terminal.paused.send_replace(false);
            }
        }
    }
}

pub enum RemoteInput {
    Bytes(Vec<u8>),
    Resize(Dimensions),
}

/// Dropping this handle asks the remote task to detach, not to destroy a Rex block.
pub struct RemoteTerminal {
    input: mpsc::Sender<RemoteInput>,
    paused: watch::Sender<bool>,
    stop: Option<oneshot::Sender<()>>,
}

impl Drop for RemoteTerminal {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

/// The remote implementation owns this end; its task must select on `stop`
/// even while paused or waiting to deliver output.
pub struct RemoteIo {
    pub input: mpsc::Receiver<RemoteInput>,
    pub paused: watch::Receiver<bool>,
    pub stop: oneshot::Receiver<()>,
    pub output: mpsc::Sender<String>,
    pub exit: Option<oneshot::Sender<u32>>,
}

impl RemoteIo {
    #[must_use]
    pub fn new() -> (Spawned, Self) {
        let (input, input_rx) = mpsc::channel(64);
        let (paused, paused_rx) = watch::channel(false);
        let (stop, stop_rx) = oneshot::channel();
        let (output_tx, output) = mpsc::channel(64);
        let (exit_tx, exit) = oneshot::channel();
        (
            Spawned {
                terminal: Terminal::Remote(RemoteTerminal {
                    input,
                    paused,
                    stop: Some(stop),
                }),
                output,
                exit,
            },
            Self {
                input: input_rx,
                paused: paused_rx,
                stop: stop_rx,
                output: output_tx,
                exit: Some(exit_tx),
            },
        )
    }

    pub fn finish(&mut self, code: u32) {
        if let Some(exit) = self.exit.take() {
            let _ = exit.send(code);
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum BackendError {
    /// The visitor left, or gave up at a prompt.
    #[error("the login was abandoned")]
    Abandoned(SessionEnd),
    #[error("{0}")]
    Ssh(#[from] ssh::SshBackendError),
    #[error("{0}")]
    Pty(#[from] SpawnError),
    #[error("{0}")]
    Rex(#[from] crate::services::rex::RexError),
    #[error("{0}")]
    RexSetup(#[from] crate::services::rex::RexSetupError),
    #[error("Select an authenticated Rex session and terminal block before opening a terminal.")]
    RexSelection,
}

impl From<SessionEnd> for BackendError {
    fn from(end: SessionEnd) -> Self {
        Self::Abandoned(end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error;

    #[test]
    fn backend_wrappers_retain_concrete_error_sources() {
        let pty: BackendError =
            SpawnError::OpenPty(std::io::Error::from(std::io::ErrorKind::PermissionDenied).into())
                .into();
        assert!(matches!(&pty, BackendError::Pty(SpawnError::OpenPty(_))));
        let spawn = pty.source().expect("PTY source");
        assert!(spawn.is::<SpawnError>());
        assert!(
            spawn
                .source()
                .expect("vendor source")
                .is::<std::io::Error>()
        );

        let rex: BackendError = crate::services::rex::RexError::Storage.into();
        assert!(matches!(
            rex,
            BackendError::Rex(crate::services::rex::RexError::Storage)
        ));
        assert!(
            rex.source()
                .expect("generic runtime Rex source")
                .is::<crate::services::rex::RexError>()
        );

        let setup: BackendError = crate::services::rex::RexSetupError::OwnershipInitialization {
            account: "alice".into(),
            path: "/private/ownership.alice".into(),
            source: crate::services::rex::RexError::Storage,
        }
        .into();
        let cause = setup.source().expect("setup source");
        assert!(cause.is::<crate::services::rex::RexSetupError>());
        assert!(
            cause
                .source()
                .expect("ownership source")
                .is::<crate::services::rex::RexError>()
        );
    }

    #[tokio::test]
    async fn dropping_a_remote_terminal_requests_detach() {
        let (spawned, io) = RemoteIo::new();
        drop(spawned.terminal);
        assert!(io.stop.await.is_ok());
    }

    #[tokio::test]
    async fn remote_input_resize_and_flow_control_are_separate() {
        let (spawned, mut io) = RemoteIo::new();
        assert!(spawned.terminal.write(b"hi".to_vec()).is_ok());
        assert!(matches!(io.input.recv().await, Some(RemoteInput::Bytes(bytes)) if bytes == b"hi"));
        spawned.terminal.resize(Dimensions {
            cols: 100,
            rows: 40,
        });
        assert!(matches!(
            io.input.recv().await,
            Some(RemoteInput::Resize(Dimensions {
                cols: 100,
                rows: 40
            }))
        ));
        spawned.terminal.pause();
        assert!(*io.paused.borrow());
        spawned.terminal.resume();
        assert!(!*io.paused.borrow());
    }
}
