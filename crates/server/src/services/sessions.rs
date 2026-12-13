//! A terminal session: one browser connection, from login prompt to the
//! process exiting or the browser leaving.

mod flow_control;
mod login_prompt;
mod output_buffer;

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{OnceCell, mpsc};
use tokio::time::Instant;

use crate::config::CommandConfig;
use crate::metrics::ConnectionGuard;
use crate::models::{ClientEvent, SessionEnd};
use crate::services::commands::{Connection, LogSafeArgs, Plan};
use crate::services::terminals::{EnvSplit, Spawned, Terminal};
use flow_control::FlowControl;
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

/// Where a session sends what the browser shows. The routes implement it
/// over Socket.IO; tests implement it over a channel.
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
    /// The session is over.
    fn logout(&self);
}

/// Runs sessions. Cheap to clone.
#[derive(Debug, Clone)]
pub struct SessionService {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    commands: CommandConfig,
    is_root: bool,
    split: OnceCell<EnvSplit>,
}

impl SessionService {
    #[must_use]
    pub fn new(commands: CommandConfig, is_root: bool) -> Self {
        Self {
            inner: Arc::new(Inner {
                commands,
                is_root,
                split: OnceCell::new(),
            }),
        }
    }

    /// Runs one session to its end, and says why it ended.
    pub async fn run<C: Client>(
        &self,
        client: C,
        connection: Connection,
        mut inbox: mpsc::Receiver<Incoming>,
    ) -> SessionEnd {
        let _connection = ConnectionGuard::new();
        let end = self.serve(&client, &connection, &mut inbox).await;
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
        let args = match commands.plan(connection, self.inner.is_root) {
            Plan::Ready(args) => args,
            Plan::NeedsUsername => match login_prompt::ask(client, inbox).await {
                Ok(user) => commands.ssh_command(connection, &user),
                Err(end) => return end,
            },
        };
        tracing::debug!(command = %LogSafeArgs(&args), "command generated");

        let split = *self.inner.split.get_or_init(EnvSplit::detect).await;
        let address = destination(&args).to_owned();
        let spawned = match Terminal::spawn(args, split).await {
            Ok(spawned) => spawned,
            Err(error) => {
                tracing::warn!(error = %error, "couldn't start the terminal");
                client.logout();
                return SessionEnd::SpawnFailure;
            }
        };
        tracing::info!(
            pid = spawned.terminal.pid(),
            address,
            "process started on behalf of user"
        );
        if client.login().is_err() {
            return SessionEnd::SocketDisconnect;
        }
        relay(client, spawned, inbox).await
    }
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
                    client.logout();
                }
                tracing::info!(exit_code = code.unwrap_or(1), pid = terminal.pid(), "process exited");
                return SessionEnd::PtyExit;
            }
            incoming = inbox.recv() => match incoming {
                None | Some(Incoming::Disconnected) => return SessionEnd::SocketDisconnect,
                Some(Incoming::Event(ClientEvent::Input(input))) => {
                    if terminal.write(input.into_bytes()).is_err() {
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

/// The SSH destination, or `localhost` for a local command.
fn destination(args: &[String]) -> &str {
    args.iter()
        .position(|arg| arg == "--")
        .and_then(|dashes| args.get(dashes + 1))
        .map_or("localhost", String::as_str)
}

#[cfg(all(test, unix))]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::models::{Dimensions, TerminalInput};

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
        fn logout(&self) {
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
        Incoming::Event(ClientEvent::Input(TerminalInput::Text(text.into())))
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
