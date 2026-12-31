//! A terminal session: one browser connection, from login prompt to the
//! process exiting or the browser leaving.

mod flow_control;
mod login_prompt;
mod output_buffer;

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{OnceCell, mpsc};
use tokio::time::Instant;

use crate::config::{Backend, BackendKind, CommandConfig};
use crate::error::describe;
use crate::metrics::ConnectionGuard;
use crate::models::{ClientEvent, SessionEnd};
use crate::services::backends::{self, BackendError, Prompter, Spawned, Terminal};
use crate::services::commands::{self, Connection};
use crate::services::rex::RexService;
use crate::services::terminals::EnvSplit;
use flow_control::FlowControl;
use login_prompt::{Early, Visitor};
use output_buffer::OutputBuffer;

/// How long to keep reading a process's last output after it exits.
const FINAL_OUTPUT_WAIT: Duration = Duration::from_millis(100);

/// Messages for a session from its browser connection.
#[derive(Debug, PartialEq, Eq)]
pub enum Incoming {
    Event(ClientEvent),
    Disconnected,
}

/// The browser has gone; nothing more can be sent.
#[derive(Debug, thiserror::Error)]
#[error("the browser disconnected")]
pub struct Gone;

/// Where a session sends what the browser shows. The terminal routes
/// implement it for both transports; tests implement it over a channel.
pub trait Client: Send + Sync + 'static {
    /// Terminal output.
    ///
    /// # Errors
    /// [`Gone`] once the browser has disconnected.
    fn data(&self, text: &str) -> Result<(), Gone>;
    /// The terminal is ready.
    ///
    /// # Errors
    /// [`Gone`] once the browser has disconnected.
    fn login(&self) -> Result<(), Gone>;
    /// The session is over, for `reason` unless its program ended.
    fn logout(&self, reason: Option<&str>);
}

/// Runs sessions. Cheap to clone.
#[derive(Debug, Clone)]
pub struct SessionService {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    commands: CommandConfig,
    backend: BackendKind,
    rex: Option<RexService>,
    split: OnceCell<EnvSplit>,
}

impl SessionService {
    #[must_use]
    pub fn new(commands: CommandConfig, is_root: bool) -> Self {
        let backend = Backend::Auto.resolve(&commands, is_root);
        Self::with_backend(commands, backend, None)
    }

    #[must_use]
    pub fn with_backend(
        commands: CommandConfig,
        backend: BackendKind,
        rex: Option<RexService>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                commands,
                backend,
                rex,
                split: OnceCell::new(),
            }),
        }
    }

    #[must_use]
    pub fn backend(&self) -> BackendKind {
        self.inner.backend
    }

    #[must_use]
    pub fn rex(&self) -> Option<&RexService> {
        self.inner.rex.as_ref()
    }

    /// Runs one session to its end, and says why it ended.
    pub async fn run<C: Client>(
        &self,
        client: C,
        connection: Connection,
        mut inbox: mpsc::Receiver<Incoming>,
    ) -> SessionEnd {
        let _connection = ConnectionGuard::new();
        let end = tokio::select! {
            biased;
            () = connection.expired() => { client.logout(None); SessionEnd::LoginRejected }
            end = self.serve(&client, &connection, &mut inbox) => end,
        };
        tracing::info!(reason = end.label(), "session ended");
        end
    }

    async fn serve<C: Client>(
        &self,
        client: &C,
        connection: &Connection,
        inbox: &mut mpsc::Receiver<Incoming>,
    ) -> SessionEnd {
        let commands = &self.inner.commands;
        let mut early = Early::default();
        let result = match self.inner.backend {
            BackendKind::Pty => {
                let args = commands::login_command(&commands.command, connection.remote_address);
                let split = *self.inner.split.get_or_init(EnvSplit::detect).await;
                Terminal::spawn(args, split)
                    .await
                    .map_err(BackendError::Pty)
            }
            BackendKind::Ssh => {
                let mut visitor = Visitor::new(client, inbox);
                let configured = backends::ssh::configured_user(commands, connection);
                // A command in the SSH configuration may be what decides for a
                // verified visitor, and they needn't stay for it. Anybody else's
                // answer comes at once, and what they typed is for the prompt.
                let configured = if connection.verified_username().is_some() {
                    match visitor.attend(configured).await {
                        Ok(user) => user,
                        Err(end) => {
                            client.logout(None);
                            return end;
                        }
                    }
                } else {
                    configured.await
                };
                early = visitor.into_early();
                let user = match configured {
                    Ok(user) => user,
                    Err(error) => {
                        tracing::warn!(
                            error = describe(&error),
                            "couldn't resolve SSH configuration"
                        );
                        fail(client, "\r\n", &error);
                        return SessionEnd::SpawnFailure;
                    }
                };
                // As on a command line, a typed name loses characters no account
                // has. A verified one is used exactly or not at all.
                let verified = connection.verified_username().is_some();
                let user = match user {
                    Some(user) if verified => user,
                    user => {
                        let named = user.map(|user| commands::escape_username(&user));
                        match login_prompt::settle(
                            client,
                            inbox,
                            named,
                            commands.page_names_host(connection),
                        )
                        .await
                        {
                            Ok(user) => user,
                            Err(end) => return end,
                        }
                    }
                };
                // The username is settled: the browser clears its line and sends
                // its size before anything else is shown.
                if client.login().is_err() {
                    return SessionEnd::SocketDisconnect;
                }
                let mut visitor = Visitor::resume(client, inbox, early);
                let result = backends::ssh::spawn(commands, connection, &user, &mut visitor).await;
                early = visitor.into_early();
                result
            }
            BackendKind::Rex => match (
                &self.inner.rex,
                &connection.authorization,
                &connection.session_id,
                &connection.block_id,
            ) {
                (Some(rex), Some(authorization), Some(session), Some(block)) => {
                    rex.terminal(&authorization.identity().username, session, block)
                        .await
                }
                _ => Err(BackendError::RexSelection),
            },
        };
        let spawned = match result {
            Ok(spawned) => spawned,
            Err(BackendError::Abandoned(end)) => {
                client.logout(None);
                return end;
            }
            Err(error) => {
                tracing::warn!(error = describe(&error), backend = ?self.inner.backend, "couldn't start the terminal");
                // An SSH login has already started a line of its own.
                let gap = match self.inner.backend {
                    BackendKind::Ssh => "",
                    _ => "\r\n",
                };
                fail(client, gap, &error);
                return SessionEnd::SpawnFailure;
            }
        };
        tracing::info!(pid = spawned.terminal.pid(), backend = ?self.inner.backend, "terminal ready");
        if self.inner.backend != BackendKind::Ssh && client.login().is_err() {
            return SessionEnd::SocketDisconnect;
        }
        early.replay(&spawned.terminal);
        relay(client, spawned, inbox).await
    }
}

/// Ends a session that couldn't start. The error goes in the terminal, and with the end of the
/// session too: the browser takes the terminal away.
fn fail<C: Client>(client: &C, gap: &str, error: &BackendError) {
    let error = error.to_string();
    let _ = client.data(&format!("{gap}{}\r\n", error.replace('\n', "\r\n")));
    client.logout(Some(&error));
}

/// Moves output to the browser and events to the terminal until one side ends.
async fn relay<C: Client>(
    client: &C,
    spawned: Spawned,
    inbox: &mut mpsc::Receiver<Incoming>,
) -> SessionEnd {
    let Spawned {
        terminal,
        mut output,
        mut exit,
    } = spawned;
    let mut buffer = OutputBuffer::default();
    let mut flow = FlowControl::default();
    let mut output_open = true;
    loop {
        let deadline = buffer.deadline();
        tokio::select! {
            chunk = output.recv(), if output_open => match chunk {
                Some(text) => {
                    if flow.account(&text) {
                        terminal.pause();
                    }
                    if buffer.push(text) && client.data(&buffer.take()).is_err() {
                        return SessionEnd::SocketDisconnect;
                    }
                }
                None => output_open = false,
            },
            () = sleep_until(deadline) => {
                if client.data(&buffer.take()).is_err() {
                    return SessionEnd::SocketDisconnect;
                }
            }
            code = &mut exit => {
                terminal.resume();
                let _ = tokio::time::timeout(FINAL_OUTPUT_WAIT, async {
                    while let Some(text) = output.recv().await {
                        buffer.push(text);
                    }
                })
                .await;
                if client.data(&buffer.take()).is_ok() {
                    client.logout(None);
                }
                tracing::info!(exit_code = code.unwrap_or(1), pid = terminal.pid(), "process exited");
                return SessionEnd::PtyExit;
            }
            incoming = inbox.recv() => match incoming {
                None | Some(Incoming::Disconnected) => return SessionEnd::SocketDisconnect,
                Some(Incoming::Event(ClientEvent::Input(input))) => {
                    if terminal.write(input).is_err() {
                        tracing::warn!(pid = terminal.pid(), "terminal input dropped: the process isn't reading it");
                    }
                }
                Some(Incoming::Event(ClientEvent::Resize(dimensions))) => terminal.resize(dimensions),
                Some(Incoming::Event(ClientEvent::Commit(commit))) => match flow.commit(commit) {
                    Ok(true) => terminal.resume(),
                    Ok(false) => {}
                    Err(error) => tracing::debug!(pid = terminal.pid(), %error, "ignoring flow-control commit"),
                },
            },
        }
    }
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::models::Dimensions;

    #[derive(Default)]
    struct Recorder {
        data: Mutex<String>,
        logged_out: Mutex<bool>,
    }

    impl Client for Arc<Recorder> {
        fn data(&self, text: &str) -> Result<(), Gone> {
            self.data.lock().expect("lock").push_str(text);
            Ok(())
        }
        fn login(&self) -> Result<(), Gone> {
            Ok(())
        }
        fn logout(&self, _reason: Option<&str>) {
            *self.logged_out.lock().expect("lock") = true;
        }
    }

    async fn spawn(script: &str) -> Spawned {
        Terminal::spawn(
            vec!["sh".into(), "-c".into(), script.into()],
            EnvSplit::Unsupported,
        )
        .await
        .expect("spawns")
    }

    fn input(text: &str) -> Incoming {
        Incoming::Event(ClientEvent::Input(text.as_bytes().to_vec()))
    }

    #[tokio::test]
    async fn input_and_resizes_reach_the_process_and_its_exit_logs_out() {
        let client = Arc::new(Recorder::default());
        let (tx, mut rx) = mpsc::channel(8);
        tx.send(Incoming::Event(ClientEvent::Resize(Dimensions {
            cols: 101,
            rows: 33,
        })))
        .await
        .expect("queued");
        tx.send(input("world\r")).await.expect("queued");
        let end = tokio::time::timeout(
            Duration::from_secs(10),
            relay(
                &client,
                spawn("read line; echo \"got:$line size:$(stty size)\"").await,
                &mut rx,
            ),
        )
        .await
        .expect("session ended in time");
        assert_eq!(end, SessionEnd::PtyExit);
        let screen = client.data.lock().expect("lock").clone();
        assert!(screen.contains("got:world size:33 101"), "{screen}");
        assert!(*client.logged_out.lock().expect("lock"));
    }

    #[tokio::test]
    async fn output_written_just_before_exit_is_not_lost() {
        let client = Arc::new(Recorder::default());
        let (_tx, mut rx) = mpsc::channel(8);
        let end = relay(&client, spawn("seq 1 2000").await, &mut rx).await;
        assert_eq!(end, SessionEnd::PtyExit);
        assert!(client.data.lock().expect("lock").contains("2000"));
    }

    #[tokio::test]
    async fn the_browser_leaving_ends_the_session() {
        let client = Arc::new(Recorder::default());
        let (tx, mut rx) = mpsc::channel(8);
        tx.send(Incoming::Disconnected).await.expect("queued");
        let end = relay(&client, spawn("sleep 30").await, &mut rx).await;
        assert_eq!(end, SessionEnd::SocketDisconnect);
        assert!(!*client.logged_out.lock().expect("lock"));
    }
}
