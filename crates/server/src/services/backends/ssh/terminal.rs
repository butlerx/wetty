//! A terminal on a signed-in connection: opening it, then carrying its input
//! and output until either side ends it.

use std::collections::VecDeque;
use std::time::Duration;

use russh::client::Msg;
use russh::{Channel, ChannelMsg, ChannelReadHalf, ChannelWriteHalf};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;

use super::config::Resolved;
use super::route::{Connected, DISCONNECT_TIMEOUT};
use super::{BackendError, SshBackendError, SshTimeoutStage, WINDOW_SIZE};
use crate::models::Dimensions;
use crate::services::backends::{RemoteInput, RemoteIo, Spawned};
use crate::services::terminals::Utf8Decoder;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const FAILED_EXIT: u32 = 255;
/// The size of a terminal until the browser says what it has.
const USUAL_SIZE: Dimensions = Dimensions { cols: 80, rows: 30 };

/// Starts `command`, or a shell, once the server has accepted both a PTY and it.
/// The PTY has the browser's `size` from the start: the command may read it at once.
///
/// # Errors
/// Returns why the server didn't, after disconnecting from it.
pub(super) async fn open(
    ssh: Connected,
    target: &Resolved,
    command: Option<String>,
    size: Option<Dimensions>,
) -> Result<Spawned, BackendError> {
    let size = size.unwrap_or(USUAL_SIZE);
    let setup = timeout(REQUEST_TIMEOUT, request(&ssh, target, command, size))
        .await
        .map_err(|_| {
            BackendError::from(SshBackendError::Timeout {
                stage: SshTimeoutStage::PtyRequest,
            })
        })
        .and_then(std::convert::identity);
    let (channel, pending) = match setup {
        Ok(value) => value,
        Err(error) => {
            ssh.disconnect().await;
            return Err(error);
        }
    };
    let (spawned, io) = RemoteIo::new();
    tokio::spawn(run(ssh, target.host.clone(), channel, pending, io));
    Ok(spawned)
}

/// Asks for the terminal, returning what arrived before it was accepted.
async fn request(
    ssh: &Connected,
    target: &Resolved,
    command: Option<String>,
    size: Dimensions,
) -> Result<(Channel<Msg>, VecDeque<ChannelMsg>), BackendError> {
    let mut channel = ssh.handle.channel_open_session().await?;
    let mut pending = VecDeque::new();
    channel
        .request_pty(
            true,
            "xterm-256color",
            u32::from(size.cols),
            u32::from(size.rows),
            0,
            0,
            &[],
        )
        .await?;
    wait_reply(&mut channel, &mut pending, "PTY").await?;
    for (name, value) in &target.environment {
        channel
            .set_env(false, name.as_str(), value.as_str())
            .await?;
    }
    if let Some(command) = command {
        channel.exec(true, command).await?;
    } else {
        channel.request_shell(true).await?;
    }
    wait_reply(&mut channel, &mut pending, "shell/exec").await?;
    Ok((channel, pending))
}

async fn wait_reply(
    channel: &mut Channel<Msg>,
    pending: &mut VecDeque<ChannelMsg>,
    request: &'static str,
) -> Result<(), BackendError> {
    let mut bytes = 0;
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => return Ok(()),
            Some(ChannelMsg::Failure) => {
                return Err(SshBackendError::RejectedRequest { request }.into());
            }
            Some(ChannelMsg::Eof | ChannelMsg::Close) | None => {
                return Err(SshBackendError::ClosedBeforeReply { request }.into());
            }
            Some(message) => {
                bytes += match &message {
                    ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => data.len(),
                    _ => 1,
                };
                if bytes > WINDOW_SIZE as usize || pending.len() >= 1024 {
                    return Err(SshBackendError::ExcessivePendingData { request }.into());
                }
                pending.push_back(message);
            }
        }
    }
}

async fn run(
    ssh: Connected,
    host: String,
    channel: Channel<Msg>,
    pending: VecDeque<ChannelMsg>,
    mut io: RemoteIo,
) {
    let (mut read, write) = channel.split();
    let code = pump(&mut read, &write, pending, &mut io).await;
    if let Some(code) = code {
        // Without a status of its own, the session ended because the server went.
        let lost = if code == FAILED_EXIT && ssh.handle.is_closed() {
            format!("Connection to {host} closed by remote host.\r\n")
        } else {
            String::new()
        };
        let text = format!("{lost}Connection to {host} closed.\r\n");
        send_output(&io.output, &mut io.paused, &mut io.stop, text).await;
    }
    let _ = timeout(DISCONNECT_TIMEOUT, write.close()).await;
    ssh.disconnect().await;
    // Also shutdown the socket immediately rather than trusting the peer to
    // process a disconnect. Dropped output handles cannot hold a session open.
    drop(ssh);
    if let Some(code) = code {
        io.finish(code);
    }
}

async fn forward_input(
    input: &mut mpsc::Receiver<RemoteInput>,
    channel: &ChannelWriteHalf<Msg>,
) -> Result<(), russh::Error> {
    while let Some(input) = input.recv().await {
        match input {
            RemoteInput::Bytes(bytes) => channel.data_bytes(bytes).await?,
            RemoteInput::Resize(dimensions) => {
                channel
                    .window_change(u32::from(dimensions.cols), u32::from(dimensions.rows), 0, 0)
                    .await?;
            }
        }
    }
    Ok(())
}

async fn pump(
    read: &mut ChannelReadHalf,
    write: &ChannelWriteHalf<Msg>,
    mut pending: VecDeque<ChannelMsg>,
    io: &mut RemoteIo,
) -> Option<u32> {
    let input = forward_input(&mut io.input, write);
    tokio::pin!(input);
    let mut output = OutputState::default();
    loop {
        let paused = *io.paused.borrow();
        let message = tokio::select! {
            biased;
            _ = &mut io.stop => return None,
            changed = io.paused.changed() => {
                if changed.is_err() { return None; }
                continue;
            },
            result = &mut input => {
                return result.err().map(|_| FAILED_EXIT);
            },
            message = async {
                if let Some(message) = pending.pop_front() { Some(message) } else { read.wait().await }
            }, if !paused => message,
        };
        match output.accept(message) {
            OutputEvent::Pending => {}
            OutputEvent::Text(text) => {
                if !send_output(&io.output, &mut io.paused, &mut io.stop, text).await {
                    return None;
                }
            }
            OutputEvent::End { text, code } => {
                if !send_output(&io.output, &mut io.paused, &mut io.stop, text).await {
                    return None;
                }
                return Some(code);
            }
        }
    }
}

#[derive(Default)]
struct OutputState {
    // Separate, so an interleaved stderr packet cannot split a stdout character.
    stdout: Utf8Decoder,
    stderr: Utf8Decoder,
    status: Option<u32>,
}

#[derive(Debug, PartialEq, Eq)]
enum OutputEvent {
    Pending,
    Text(String),
    End { text: String, code: u32 },
}

impl OutputState {
    fn accept(&mut self, message: Option<ChannelMsg>) -> OutputEvent {
        match message {
            Some(ChannelMsg::Data { data }) => OutputEvent::Text(self.stdout.decode(&data)),
            Some(ChannelMsg::ExtendedData { data, .. }) => {
                OutputEvent::Text(self.stderr.decode(&data))
            }
            Some(ChannelMsg::ExitStatus { exit_status }) => {
                self.status = Some(exit_status);
                OutputEvent::Pending
            }
            Some(ChannelMsg::ExitSignal { .. }) => {
                self.status = Some(FAILED_EXIT);
                OutputEvent::Pending
            }
            Some(ChannelMsg::Close) | None => OutputEvent::End {
                text: self.stdout.finish() + &self.stderr.finish(),
                code: self.status.unwrap_or(FAILED_EXIT),
            },
            // EOF ends the byte stream, not the channel: status and final
            // output may still arrive before Close. Never report success here.
            _ => OutputEvent::Pending,
        }
    }
}

async fn send_output(
    output: &mpsc::Sender<String>,
    paused: &mut watch::Receiver<bool>,
    stop: &mut oneshot::Receiver<()>,
    text: String,
) -> bool {
    if text.is_empty() {
        return true;
    }
    loop {
        let is_paused = *paused.borrow();
        tokio::select! {
            biased;
            _ = &mut *stop => return false,
            changed = paused.changed() => if changed.is_err() { return false; },
            permit = output.reserve(), if !is_paused => match permit {
                Ok(permit) => { permit.send(text); return true; },
                Err(_) => return false,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eof_does_not_finish_or_report_success_without_exit_status() {
        let mut output = OutputState::default();
        assert_eq!(output.accept(Some(ChannelMsg::Eof)), OutputEvent::Pending);
        assert_eq!(
            output.accept(Some(ChannelMsg::Close)),
            OutputEvent::End {
                text: String::new(),
                code: FAILED_EXIT
            }
        );
        assert_eq!(
            OutputState::default().accept(None),
            OutputEvent::End {
                text: String::new(),
                code: FAILED_EXIT
            }
        );
    }

    #[test]
    fn exit_status_and_final_output_are_preserved_until_channel_close() {
        let mut output = OutputState::default();
        assert_eq!(
            output.accept(Some(ChannelMsg::Data {
                data: bytes::Bytes::from_static(b"\xe2")
            })),
            OutputEvent::Text(String::new())
        );
        assert_eq!(
            output.accept(Some(ChannelMsg::ExtendedData {
                data: bytes::Bytes::from_static(b"stderr"),
                ext: 1
            })),
            OutputEvent::Text("stderr".into())
        );
        assert_eq!(
            output.accept(Some(ChannelMsg::Data {
                data: bytes::Bytes::from_static(b"\x82\xac")
            })),
            OutputEvent::Text("€".into())
        );
        assert_eq!(
            output.accept(Some(ChannelMsg::ExitStatus { exit_status: 7 })),
            OutputEvent::Pending
        );
        assert_eq!(
            output.accept(Some(ChannelMsg::Data {
                data: bytes::Bytes::from_static(b"tail\xe2")
            })),
            OutputEvent::Text("tail".into())
        );
        assert_eq!(output.accept(Some(ChannelMsg::Eof)), OutputEvent::Pending);
        assert_eq!(
            output.accept(Some(ChannelMsg::Close)),
            OutputEvent::End {
                text: "�".into(),
                code: 7
            }
        );
    }

    #[test]
    fn a_status_received_after_eof_is_not_lost() {
        let mut output = OutputState::default();
        assert_eq!(output.accept(Some(ChannelMsg::Eof)), OutputEvent::Pending);
        assert_eq!(
            output.accept(Some(ChannelMsg::ExitStatus { exit_status: 0 })),
            OutputEvent::Pending
        );
        assert_eq!(
            output.accept(Some(ChannelMsg::Close)),
            OutputEvent::End {
                text: String::new(),
                code: 0
            }
        );
    }

    #[tokio::test]
    async fn dropping_terminal_interrupts_a_backpressured_output_send() {
        let (spawned, mut io) = RemoteIo::new();
        while io.output.try_send("queued".into()).is_ok() {}
        let send = send_output(&io.output, &mut io.paused, &mut io.stop, "blocked".into());
        tokio::pin!(send);
        assert!(timeout(Duration::from_millis(20), &mut send).await.is_err());
        drop(spawned.terminal);
        assert!(
            !timeout(Duration::from_secs(1), send)
                .await
                .expect("stop interrupts queue wait")
        );
    }

    #[tokio::test]
    async fn paused_output_waits_for_resume_and_is_still_cancellable() {
        let (mut spawned, mut io) = RemoteIo::new();
        spawned.terminal.pause();
        let send = send_output(
            &io.output,
            &mut io.paused,
            &mut io.stop,
            "after resume".into(),
        );
        tokio::pin!(send);
        assert!(timeout(Duration::from_millis(20), &mut send).await.is_err());
        assert!(spawned.output.try_recv().is_err());
        spawned.terminal.resume();
        assert!(
            timeout(Duration::from_secs(1), send)
                .await
                .expect("resume delivers output")
        );
        assert_eq!(spawned.output.recv().await.as_deref(), Some("after resume"));

        let (spawned, mut io) = RemoteIo::new();
        spawned.terminal.pause();
        let send = send_output(
            &io.output,
            &mut io.paused,
            &mut io.stop,
            "never delivered".into(),
        );
        tokio::pin!(send);
        assert!(timeout(Duration::from_millis(20), &mut send).await.is_err());
        drop(spawned.terminal);
        assert!(
            !timeout(Duration::from_secs(1), send)
                .await
                .expect("stop interrupts paused output")
        );
    }
}
