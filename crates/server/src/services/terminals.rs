//! A process running in a pseudo-terminal.
//!
//! [`Terminal::spawn`] starts a program in a PTY and hands back
//! its output as decoded text. Dropping the [`Terminal`] ends the process:
//! `SIGHUP`, then `SIGKILL` if it is still there after a grace period.

mod command;
mod decoder;
mod gate;
mod pty;
mod terminate;

use std::io::{Read, Write};
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use portable_pty::PtySize;
use tokio::sync::{mpsc, oneshot};

pub(crate) use decoder::Utf8Decoder;

use crate::models::Dimensions;
use gate::Gate;

/// Output chunks waiting for the session. The reader blocks when it is full,
/// which stops reading the PTY and so pauses the process.
const OUTPUT_QUEUE: usize = 64;
/// Input writes waiting for the PTY. Input past this is dropped, not queued.
const INPUT_QUEUE: usize = 64;
const READ_BUFFER: usize = 8192;
const INITIAL_SIZE: PtySize = PtySize {
    rows: 30,
    cols: 80,
    pixel_width: 0,
    pixel_height: 0,
};

/// The terminal couldn't be started.
#[derive(Debug, thiserror::Error)]
pub enum SpawnError {
    #[error("invalid local command: {0}")]
    Parse(&'static str),
    #[error("the local command needs a program name")]
    EmptyCommand,
    #[error("couldn't open a pseudo-terminal")]
    // portable-pty returns anyhow::Error; retain that concrete vendor type at our boundary.
    OpenPty(#[source] anyhow::Error),
    #[error("couldn't start the local command")]
    Command(#[source] anyhow::Error),
    #[error("starting the command stopped unexpectedly")]
    Join(#[from] tokio::task::JoinError),
}

/// Input arrived faster than the process reads it, and was dropped.
#[derive(Debug, thiserror::Error)]
#[error("terminal input queue is full")]
pub struct InputDropped;

/// A started terminal: the handle that controls it, and its two streams.
pub struct Spawned {
    pub terminal: Terminal,
    /// Decoded output; closes once the process has closed the terminal.
    pub output: mpsc::Receiver<String>,
    /// The exit code, once the process exits.
    pub exit: oneshot::Receiver<u32>,
}

/// A running process in a PTY.
pub struct Terminal {
    pid: Option<u32>,
    master: pty::Master,
    input: mpsc::Sender<Vec<u8>>,
    gate: Arc<Gate>,
    exited: Arc<AtomicBool>,
    killer: Box<dyn portable_pty::ChildKiller + Send + Sync>,
}

impl Terminal {
    /// Starts system login or the configured local command in a new PTY.
    ///
    /// # Errors
    /// [`SpawnError`] when the PTY can't be opened or the command can't start.
    pub async fn spawn(
        command: &str,
        remote_address: Option<IpAddr>,
    ) -> Result<Spawned, SpawnError> {
        let command = command.to_owned();
        tokio::task::spawn_blocking(move || Self::spawn_blocking(&command, remote_address)).await?
    }

    fn spawn_blocking(
        command: &str,
        remote_address: Option<IpAddr>,
    ) -> Result<Spawned, SpawnError> {
        let command = command::build(command, remote_address)?;
        let pty::Process {
            master,
            mut child,
            reader,
            writer,
        } = pty::spawn(command, INITIAL_SIZE)?;
        let killer = child.clone_killer();
        let pid = child.process_id();

        let gate = Arc::new(Gate::default());
        let exited = Arc::new(AtomicBool::new(false));
        let (output_tx, output) = mpsc::channel(OUTPUT_QUEUE);
        let (input, input_rx) = mpsc::channel(INPUT_QUEUE);
        let (exit_tx, exit) = oneshot::channel();

        spawn_thread("wetty-pty-read", {
            let gate = Arc::clone(&gate);
            move || read_output(reader, &gate, &output_tx)
        });
        spawn_thread("wetty-pty-write", move || write_input(writer, input_rx));
        spawn_thread("wetty-pty-wait", {
            let exited = Arc::clone(&exited);
            move || {
                let code = child.wait().map_or(1, |status| status.exit_code());
                exited.store(true, Ordering::Release);
                let _ = exit_tx.send(code);
            }
        });

        let terminal = Self {
            pid,
            master,
            input,
            gate,
            exited,
            killer,
        };
        Ok(Spawned {
            terminal,
            output,
            exit,
        })
    }

    /// The process ID, when the platform reports one.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Queues `bytes` for the process's input.
    ///
    /// # Errors
    /// [`InputDropped`] when the process isn't keeping up with its input.
    pub fn write(&self, bytes: Vec<u8>) -> Result<(), InputDropped> {
        self.input.try_send(bytes).map_err(|_| InputDropped)
    }

    /// Resizes the terminal. A size the PTY refuses is logged and ignored.
    pub fn resize(&self, Dimensions { cols, rows }: Dimensions) {
        if let Err(error) = self.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        }) {
            tracing::debug!(pid = self.pid, %error, "resize rejected by the PTY");
        }
    }

    /// Stops reading the process's output, so it blocks once the PTY's buffer is full.
    pub fn pause(&self) {
        self.gate.close();
    }

    pub fn resume(&self) {
        self.gate.open();
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // Let a paused reader run to the end of the output.
        self.gate.open();
        if !self.exited.load(Ordering::Acquire) {
            terminate::terminate(self.pid, &mut *self.killer, Arc::clone(&self.exited));
        }
    }
}

fn spawn_thread(name: &str, work: impl FnOnce() + Send + 'static) {
    if let Err(error) = std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(work)
    {
        tracing::error!(%error, thread = name, "couldn't start a terminal thread");
    }
}

/// Reads the PTY until it closes, sending decoded text to the session.
fn read_output(mut reader: Box<dyn Read + Send>, gate: &Gate, output: &mpsc::Sender<String>) {
    let mut decoder = Utf8Decoder::default();
    let mut buffer = vec![0; READ_BUFFER];
    loop {
        gate.wait_open();
        match reader.read(&mut buffer) {
            // EIO is how Linux reports that the process closed the terminal.
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let text = decoder.decode(&buffer[..read]);
                if !text.is_empty() && output.blocking_send(text).is_err() {
                    return;
                }
            }
        }
    }
    let rest = decoder.finish();
    if !rest.is_empty() {
        let _ = output.blocking_send(rest);
    }
}

fn write_input(mut writer: Box<dyn Write + Send>, mut input: mpsc::Receiver<Vec<u8>>) {
    while let Some(bytes) = input.blocking_recv() {
        if writer
            .write_all(&bytes)
            .and_then(|()| writer.flush())
            .is_err()
        {
            break;
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::time::Duration;

    use super::*;

    async fn output_until(output: &mut mpsc::Receiver<String>, needle: &str) -> String {
        let mut seen = String::new();
        tokio::time::timeout(Duration::from_secs(10), async {
            while !seen.contains(needle) {
                match output.recv().await {
                    Some(chunk) => seen.push_str(&chunk),
                    None => break,
                }
            }
        })
        .await
        .expect("output arrived in time");
        seen
    }

    #[tokio::test]
    async fn a_command_runs_and_its_output_and_exit_code_arrive() {
        let Spawned {
            terminal: _terminal,
            mut output,
            exit,
        } = Terminal::spawn(r#"sh -c 'printf "héllo\n"; exit 3'"#, None)
            .await
            .expect("spawns");
        assert!(output_until(&mut output, "héllo").await.contains("héllo"));
        assert_eq!(exit.await.expect("exit code"), 3);
    }

    async fn run_command(text: &str) -> (String, u32) {
        tokio::time::timeout(Duration::from_secs(10), async {
            let Spawned {
                terminal: _terminal,
                mut output,
                exit,
            } = Terminal::spawn(text, None).await.expect("spawns");
            let mut seen = String::new();
            while let Some(chunk) = output.recv().await {
                seen.push_str(&chunk);
            }
            (seen, exit.await.expect("exit code"))
        })
        .await
        .expect("command completed in time")
    }

    #[tokio::test]
    async fn cleared_environment_still_finds_programs_and_respects_the_working_directory() {
        let text = r#"-i -C / MESSAGE='two words' sh -c 'printf "%s:%s:%s" "$PWD" "$MESSAGE" "$1"' sh ${TERM}"#;
        assert_eq!(
            run_command(text).await,
            ("/:two words:xterm-256color".into(), 0)
        );
    }

    #[tokio::test]
    async fn lookup_uses_the_child_directory_and_preserves_the_invocation_name() {
        let depth = std::env::current_dir().expect("cwd").ancestors().count();
        let root = "../".repeat(depth);
        for (prefix, name) in [
            ("-i", "sh"),
            ("-u PATH", "sh"),
            ("-i", "bin/sh"),
            ("-i", "./bin/sh"),
            ("PATH=bin", "sh"),
        ] {
            let text = format!(r#"-C {root} {prefix} {name} -c 'printf "%s" "$0"'"#);
            assert_eq!(run_command(&text).await, (name.into(), 0), "{text}");
        }
    }

    #[tokio::test]
    async fn lookup_skips_non_executable_files() {
        let dir = std::env::temp_dir().join(format!("wetty-path-{}", std::process::id()));
        std::fs::create_dir(&dir).expect("temporary PATH entry");
        let file = dir.join("sh");
        std::fs::File::create(&file).expect("non-executable file");
        let text = format!(r#"-C "{}" PATH=.:/bin sh -c 'printf ok'"#, dir.display());
        let result = run_command(&text).await;
        std::fs::remove_file(file).expect("remove fixture");
        std::fs::remove_dir(dir).expect("remove directory");
        assert_eq!(result, ("ok".into(), 0));
    }

    #[tokio::test]
    async fn clearing_or_unsetting_the_shell_survives_exec() {
        for (text, code) in [
            ("-i /usr/bin/printenv", 0),
            ("-u SHELL /usr/bin/printenv SHELL", 1),
        ] {
            assert_eq!(run_command(text).await, (String::new(), code), "{text}");
        }
    }

    #[tokio::test]
    async fn local_commands_match_gnu_env_when_available() {
        use std::process::Command;

        let Some(env) = ["env", "genv"].into_iter().find(|name| {
            Command::new(name)
                .arg("--version")
                .output()
                .is_ok_and(|out| out.stdout.starts_with(b"env (GNU coreutils)"))
        }) else {
            return;
        };
        for text in [
            r#"-i sh -c 'printf "%s" "$0"'"#,
            r#"-i -C / bin/sh -c 'printf "%s" "$0"'"#,
            r#"printf '<%s>' ${TERM} '${TERM}' \${TERM} a\_b "c\_d" '' *.rs | # end"#,
            r#"-i -C / A=${TERM} /bin/sh -c 'printf "%s:%s:%s" "$PWD" "$A" "$TERM"'"#,
            r#"-u TERM -- A='one two' /bin/sh -c 'printf "%s:%s" "$A" "$TERM"'"#,
        ] {
            let reference = Command::new(env)
                .env("TERM", "xterm-256color")
                .args(["-S", text])
                .output()
                .expect("GNU env");
            assert!(reference.status.success(), "{text}");
            let expected = String::from_utf8(reference.stdout).expect("UTF-8");
            assert_eq!(run_command(text).await, (expected, 0), "{text}");
        }
    }

    #[tokio::test]
    async fn input_reaches_the_process() {
        let Spawned {
            terminal,
            mut output,
            ..
        } = Terminal::spawn("cat", None).await.expect("spawns");
        terminal.write(b"ping\r".to_vec()).expect("queued");
        assert!(output_until(&mut output, "ping").await.contains("ping"));
    }

    #[tokio::test]
    async fn resizing_changes_what_the_process_sees() {
        let Spawned {
            terminal,
            mut output,
            ..
        } = Terminal::spawn("sh", None).await.expect("spawns");
        terminal.resize(Dimensions {
            cols: 123,
            rows: 45,
        });
        terminal.write(b"stty size\r".to_vec()).expect("queued");
        assert!(output_until(&mut output, "45 123").await.contains("45 123"));
    }

    #[tokio::test]
    async fn dropping_the_terminal_ends_a_process_that_ignores_sighup() {
        let Spawned {
            terminal,
            mut output,
            ..
        } = Terminal::spawn(r#"sh -c 'trap "" HUP; echo ready; sleep 30'"#, None)
            .await
            .expect("spawns");
        // Only once the trap is set does this exercise the SIGKILL escalation.
        output_until(&mut output, "ready").await;
        let started = std::time::Instant::now();
        let pid = i32::try_from(terminal.pid().expect("a pid")).expect("pid fits");
        drop(terminal);
        let gone = tokio::time::timeout(Duration::from_secs(5), async {
            while terminate::alive(pid) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        assert!(gone.is_ok(), "process {pid} survived");
        assert!(
            started.elapsed() >= Duration::from_millis(200),
            "ended before the grace period: SIGHUP wasn't ignored"
        );
    }
}
