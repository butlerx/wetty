//! Streams one pane between Rex and the browser.

mod snapshot;

use std::time::Duration;

use bytes::Bytes;
use rex::Events;
use rex::data::{TerminalChunk, TerminalStream};

use self::snapshot::SnapshotMode;
use super::error::RexError;
use super::pane::Pane;
use crate::services::backends::{RemoteInput, RemoteIo};
use crate::services::terminals::Utf8Decoder;

const OUTPUT_CHUNK: usize = 8192;
/// How long a redraw waits after one failed for a reason that may pass.
const REDRAW_RETRY: Duration = Duration::from_secs(1);

/// Shows `error` in the terminal, after any `output` still waiting.
fn report_input(output: &mut Option<String>, error: RexError) {
    let notice = format!("\r\n[WeTTY: input may not have been delivered. {error}]\r\n");
    output.get_or_insert_default().push_str(&notice);
}

#[allow(
    clippy::too_many_lines,
    reason = "One select loop owns the pane's state; splitting it would hide the order of its arms."
)]
pub(super) async fn run_terminal(
    mut pane: Pane,
    mut events: Events,
    mut stream: TerminalStream,
    mut io: RemoteIo,
) {
    let output_tx = io.output.clone();
    let mut decoder = Utf8Decoder::default();
    let mut bytes = Bytes::new();
    let mut output: Option<String> = None;
    let mut exited = None;
    let mut ended = false;
    let mut mode = SnapshotMode::default();
    let mut dirty = false;
    let mut render_at = None;
    let mut connected = true;
    // The last input failure shown, so a held key doesn't fill the screen with it.
    let mut reported = None;
    loop {
        if output.is_none() && !bytes.is_empty() {
            let next = bytes.split_to(bytes.len().min(OUTPUT_CHUNK));
            let text = decoder.decode(&next);
            if !text.is_empty() {
                output = Some(text);
            }
            if output.is_none() {
                continue;
            }
        }
        if output.is_none() && bytes.is_empty() && !dirty {
            if let Some(code) = exited.take() {
                io.finish(code);
            }
            if ended {
                break;
            }
        }
        let paused = *io.paused.borrow();
        let render = async {
            match render_at {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            _ = &mut io.stop => break,
            changed = io.paused.changed() => { if changed.is_err() { break; } }
            event = events.recv(), if connected => {
                connected = !matches!(event, Err(rex::Error::ConnectionLost(_)));
                pane.observe(&event);
            }
            permit = output_tx.reserve(), if output.is_some() && !paused => {
                let Ok(permit) = permit else { break; };
                if let Some(text) = output.take() { permit.send(text); }
            }
            () = render, if dirty && output.is_none() && bytes.is_empty() && !paused => {
                let snapshot = tokio::select! {
                    _ = &mut io.stop => break,
                    snapshot = pane.vt_snapshot() => snapshot,
                };
                dirty = false;
                render_at = None;
                match snapshot {
                    Ok(frame) => bytes = Bytes::from(frame),
                    // The program is over: report that rather than wait for a last redraw.
                    Err(_) if ended || exited.is_some() => {}
                    // An incomplete redraw would show the wrong screen; it fails explicitly.
                    Err(error) if error == RexError::Invalid || pane.is_lost(error) => {
                        io.finish(1);
                        break;
                    }
                    Err(error) => {
                        tracing::debug!(%error, "Rex redraw failed; trying again");
                        dirty = true;
                        render_at = Some(tokio::time::Instant::now() + REDRAW_RETRY);
                    }
                }
            }
            input = io.input.recv() => {
                let Some(input) = input else { break; };
                let typed = matches!(input, RemoteInput::Bytes(_));
                let result = tokio::select! {
                    _ = &mut io.stop => break,
                    result = pane.input(input) => result,
                };
                match result {
                    Ok(()) => reported = None,
                    Err(error) if pane.is_lost(error) => { io.finish(1); break; }
                    // Never sent again: a request that timed out may still have arrived.
                    Err(error) => {
                        tracing::debug!(%error, typed, "Rex terminal request failed");
                        if typed && reported.replace(error) != Some(error) {
                            report_input(&mut output, error);
                        }
                    }
                }
            }
            chunk = stream.next(), if output.is_none() && bytes.is_empty() && !paused && !ended => {
                match chunk {
                    Ok(Some(TerminalChunk::Output(next))) => {
                        if let Some(next) = mode.output(next) { bytes = next; }
                        else if matches!(mode, SnapshotMode::Ghostty) {
                            dirty = true;
                            render_at.get_or_insert_with(|| tokio::time::Instant::now() + Duration::from_millis(20));
                        }
                    }
                    Ok(Some(TerminalChunk::Resize(size))) => {
                        // Rex metadata is not terminal output. Browser dimensions arrive via
                        // RemoteInput::Resize; never forward APC ownership metadata as text.
                        tracing::trace!(cols = size.cols, rows = size.rows, "Rex terminal resized");
                        if matches!(mode, SnapshotMode::Ghostty) { dirty = true; render_at = Some(tokio::time::Instant::now()); }
                    }
                    Ok(Some(TerminalChunk::ChildExited { exit_code })) => {
                        let text = decoder.decode(&mode.finish()) + &decoder.finish();
                        if !text.is_empty() { output = Some(text); }
                        exited = Some(u32::try_from(exit_code).unwrap_or(1));
                        if matches!(mode, SnapshotMode::Ghostty) { dirty = true; render_at = Some(tokio::time::Instant::now()); }
                        // This is NOT EOF: Rex leaves the stream open until detach.
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => {
                        let text = decoder.decode(&mode.finish()) + &decoder.finish();
                        if !text.is_empty() { output = Some(text); }
                        ended = true;
                        if io.exit.is_some() { exited = Some(1); }
                    }
                    Err(_) => { io.finish(1); break; }
                }
            }
        }
    }
    // Dropping TerminalStream closes only its data connection. The shared control
    // connection stays attached for workspace polling; no block/session destruction.
    drop(stream);
}

#[cfg(all(test, unix))]
mod tests {
    use std::sync::Arc;

    use rex::api::terminal;
    use serde_json::json;

    use super::*;
    use crate::models::Dimensions;
    use crate::services::rex::testing::{assign, fixture, requests, shell_view, view_changed};

    #[tokio::test]
    async fn ghostty_streams_use_authoritative_vt_redraws_and_preserve_final_output() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        mock.reply(
            "session.view",
            shell_view("session:alice", Some("client:wetty")),
        );
        mock.reply(
            "session.own_block",
            json!({"blocks":[{"block_id":"block:one","owner":"client:wetty"}]}),
        );
        let mut formatted = terminal::format::Output {
            content: "VT-ready".into(),
            ..Default::default()
        };
        mock.reply(
            "com.superlogical.terminal.format",
            serde_json::to_value(&formatted).expect("format"),
        );
        let (ticket, stream) = mock.data_stream(rex::data::TERMINAL_SUBPROTOCOL);
        stream.push(b"GHO");
        stream.push(b"STSNP\0not ANSI");
        mock.reply(
            "data.connect",
            json!({"ticket":ticket,"expires_in_ms":60000}),
        );
        let mut spawned = service
            .terminal("alice", "session:alice", "block:one")
            .await
            .expect("terminal");
        let first = tokio::time::timeout(Duration::from_secs(2), spawned.output.recv())
            .await
            .expect("redraw")
            .expect("output");
        assert_eq!(first, "\u{1b}cVT-ready");
        formatted.content = "VT-finished".into();
        mock.reply(
            "com.superlogical.terminal.format",
            serde_json::to_value(&formatted).expect("format"),
        );
        stream.push(b"unrenderable binary delta");
        stream.push_rex_message(json!({"type":"child_exited","exit_code":0}));
        let final_frame = tokio::time::timeout(Duration::from_secs(2), spawned.output.recv())
            .await
            .expect("redraw")
            .expect("output");
        assert_eq!(final_frame, "\u{1b}cVT-finished");
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), &mut spawned.exit)
                .await
                .expect("exit")
                .expect("status"),
            0
        );
        assert!(
            mock.requests()
                .iter()
                .filter(|request| request.method == "com.superlogical.terminal.format")
                .all(|request| request.payload["args"]["format"] == "vt")
        );
        drop(spawned.terminal);
    }

    #[tokio::test]
    async fn output_that_only_starts_like_a_snapshot_is_shown_when_the_program_ends() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        mock.reply(
            "session.view",
            shell_view("session:alice", Some("client:wetty")),
        );
        mock.reply(
            "session.own_block",
            json!({"blocks":[{"block_id":"block:one","owner":"client:wetty"}]}),
        );
        let (ticket, stream) = mock.data_stream(rex::data::TERMINAL_SUBPROTOCOL);
        stream.push(b"GHO");
        stream.push_rex_message(json!({"type":"child_exited","exit_code":0}));
        mock.reply(
            "data.connect",
            json!({"ticket":ticket,"expires_in_ms":60000}),
        );
        let mut spawned = service
            .terminal("alice", "session:alice", "block:one")
            .await
            .expect("terminal");
        let output = tokio::time::timeout(Duration::from_secs(2), spawned.output.recv())
            .await
            .expect("output in time");
        assert_eq!(output.as_deref(), Some("GHO"));
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), &mut spawned.exit)
                .await
                .expect("exit")
                .expect("status"),
            0
        );
    }

    #[tokio::test]
    async fn terminal_uses_rpc_input_request_ownership_and_child_exit_is_not_eof() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        mock.reply(
            "session.view",
            shell_view("session:alice", Some("client:wetty")),
        );
        mock.reply(
            "session.own_block",
            json!({"blocks":[{"block_id":"block:one","owner":"client:wetty"}]}),
        );
        let resized = Arc::new(tokio::sync::Notify::new());
        let resized_handler = Arc::clone(&resized);
        mock.on("com.superlogical.terminal.write", |request| {
            Ok(json!({"bytes_written":request["args"]["data"].as_str().expect("text").len()}))
        });
        mock.on("com.superlogical.terminal.resize", move |_| {
            resized_handler.notify_one();
            Ok(json!({}))
        });
        let (ticket, stream) = mock.data_stream(rex::data::TERMINAL_SUBPROTOCOL);
        stream.push(b"snapshot \xe2\x82");
        mock.reply(
            "data.connect",
            json!({"ticket":ticket,"expires_in_ms":60000}),
        );
        let mut spawned = service
            .terminal("alice", "session:alice", "block:one")
            .await
            .expect("terminal");
        assert_eq!(spawned.output.recv().await.expect("snapshot"), "snapshot ");
        stream.push(b"\xac");
        assert_eq!(spawned.output.recv().await.expect("unicode"), "€");
        spawned
            .terminal
            .write(b"echo hi\n".to_vec())
            .expect("input");
        spawned.terminal.resize(Dimensions {
            cols: 100,
            rows: 40,
        });
        // FIFO input processing is observed via its RPC, without polling/sleeping.
        tokio::time::timeout(Duration::from_secs(2), resized.notified())
            .await
            .expect("input RPCs completed");
        stream.push_rex_message(json!({"type":"resize","cols":100,"rows":40}));
        stream.push_rex_message(json!({"type":"child_exited","exit_code":7}));
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), &mut spawned.exit)
                .await
                .expect("exit timeout")
                .expect("exit"),
            7
        );
        assert!(!spawned.output.is_closed());
        let requests = mock.requests();
        assert!(
            requests
                .iter()
                .any(|r| r.method == "session.own_block" && r.payload["mode"] == "request")
        );
        assert!(
            requests
                .iter()
                .any(|r| r.method == "com.superlogical.terminal.write"
                    && r.payload["args"]["data"] == "echo hi\n")
        );
        assert!(
            requests
                .iter()
                .any(|r| r.method == "com.superlogical.terminal.resize"
                    && r.payload["args"]["columns"] == 100)
        );
        assert!(stream.received_from_client().is_empty());
        drop(spawned.terminal);
        assert!(
            tokio::time::timeout(Duration::from_secs(2), spawned.output.recv())
                .await
                .expect("detach")
                .is_none()
        );
        assert!(
            mock.requests()
                .iter()
                .all(|r| r.method != "session.destroy" && r.method != "block.close")
        );
    }

    #[tokio::test]
    async fn huge_snapshots_are_bounded_and_drop_stops_while_output_is_blocked_or_paused() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        mock.reply(
            "session.view",
            shell_view("session:alice", Some("client:wetty")),
        );
        mock.reply(
            "session.own_block",
            json!({"blocks":[{"block_id":"block:one","owner":"client:wetty"}]}),
        );
        let (ticket, stream) = mock.data_stream(rex::data::TERMINAL_SUBPROTOCOL);
        stream.push(vec![b'x'; 2 * 1024 * 1024]);
        mock.reply(
            "data.connect",
            json!({"ticket":ticket,"expires_in_ms":60000}),
        );
        let mut spawned = service
            .terminal("alice", "session:alice", "block:one")
            .await
            .expect("terminal");
        let first = spawned.output.recv().await.expect("snapshot piece");
        assert!(first.len() <= OUTPUT_CHUNK);
        spawned.terminal.pause();
        drop(spawned.terminal);
        tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(text) = spawned.output.recv().await {
                assert!(text.len() <= OUTPUT_CHUNK);
            }
        })
        .await
        .expect("stopped despite bounded output");
        assert!(
            mock.requests()
                .iter()
                .all(|r| r.method != "session.destroy" && r.method != "block.close")
        );
    }

    #[tokio::test]
    async fn a_refused_keystroke_keeps_the_pane_and_a_missing_block_ends_it() {
        let (mock, service) = fixture().await;
        assign(&service, "alice", "session:alice").await;
        let healthy = shell_view("session:alice", Some("client:wetty"));
        let mut with_remote_block = healthy.clone();
        with_remote_block["windows"][0]["layers"][0]["blocks"]
            .as_array_mut()
            .expect("blocks")
            .push(json!({"block_id":"block:remote","host_id":"other-host"}));
        mock.reply("session.view", healthy.clone());
        mock.reply(
            "session.own_block",
            json!({"blocks":[{"block_id":"block:one","owner":"client:wetty"}]}),
        );
        mock.on("com.superlogical.terminal.write", |request| {
            Ok(json!({"bytes_written":request["args"]["data"].as_str().expect("text").len()}))
        });
        let (ticket, stream) = mock.data_stream(rex::data::TERMINAL_SUBPROTOCOL);
        stream.push(b"ready");
        mock.reply(
            "data.connect",
            json!({"ticket":ticket,"expires_in_ms":60000}),
        );
        let mut spawned = service
            .terminal("alice", "session:alice", "block:one")
            .await
            .expect("terminal");
        assert_eq!(spawned.output.recv().await.expect("output"), "ready");
        let client = service.inner.client.lock().await.clone().expect("client");
        // Both subscribers get an event at once, so the pane has it once this one does.
        let mut events = client.events();

        mock.reply("session.view", with_remote_block);
        mock.emit(view_changed("session:alice"));
        events.recv().await.expect("event");
        spawned.terminal.write(b"a".to_vec()).expect("queued");
        let notice = tokio::time::timeout(Duration::from_secs(2), spawned.output.recv())
            .await
            .expect("notice")
            .expect("pane is open");
        assert!(notice.contains("input may not have been delivered"));
        assert!(spawned.exit.try_recv().is_err(), "the pane is still open");

        mock.reply("session.view", healthy);
        mock.emit(view_changed("session:alice"));
        events.recv().await.expect("event");
        spawned.terminal.write(b"b".to_vec()).expect("queued");
        tokio::time::timeout(Duration::from_secs(2), async {
            while requests(&mock, "com.superlogical.terminal.write") == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("typing works again");

        mock.fail(
            "com.superlogical.terminal.write",
            rex::ErrorCode::NotFound,
            404,
            "gone",
        );
        spawned.terminal.write(b"c".to_vec()).expect("queued");
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), &mut spawned.exit)
                .await
                .expect("exit")
                .expect("status"),
            1
        );
    }
}
