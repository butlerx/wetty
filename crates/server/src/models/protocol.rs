//! The terminal protocol, the same over a WebSocket or the event-stream fallback.
//!
//! The browser sends keystrokes as raw bytes (binary frames, or `POST input`)
//! and control messages as JSON (text frames, or `POST control`). The server
//! sends terminal output as UTF-8 and its own control messages as JSON.
//! `src/protocol/fixtures/messages.json` pins every control message, for the
//! TypeScript client and this server alike.
//!
//! Everything from the browser may be malformed or out of range: each parser
//! returns `None` for anything unusable, and the caller drops it.

use serde::{Deserialize, Serialize};

/// Most terminal input accepted in one message, in bytes: large pastes keep working.
pub const MAX_TERMINAL_INPUT_BYTES: usize = 1_000_000;

/// Largest control message accepted, in bytes. Control messages are a few dozen.
pub const MAX_CONTROL_BYTES: usize = 1024;

/// Largest flow-control acknowledgement accepted: the server's high
/// watermark, so one acknowledgement can drain a paused window.
pub const MAX_FLOW_CONTROL_COMMIT: u64 = 2 * 1024 * 1024;

/// Largest terminal size a client may ask for, in rows or columns.
pub const MAX_DIMENSION: u16 = 9999;

/// A message from the browser that the session acts on.
#[derive(Debug, PartialEq, Eq)]
pub enum ClientEvent {
    /// Keystrokes or a paste, as the bytes to write to the terminal.
    Input(Vec<u8>),
    Resize(Dimensions),
    Commit(Commit),
}

impl ClientEvent {
    /// Keystrokes: any non-empty bytes up to [`MAX_TERMINAL_INPUT_BYTES`].
    #[must_use]
    pub fn input(bytes: Vec<u8>) -> Option<Self> {
        (!bytes.is_empty() && bytes.len() <= MAX_TERMINAL_INPUT_BYTES).then_some(Self::Input(bytes))
    }

    /// A JSON control message: `{"type":"resize","cols":80,"rows":24}` or
    /// `{"type":"commit","size":262144}`.
    #[must_use]
    pub fn control(json: &[u8]) -> Option<Self> {
        if json.len() > MAX_CONTROL_BYTES {
            return None;
        }
        match serde_json::from_slice(json).ok()? {
            Control::Resize { cols, rows } => Dimensions::new(cols, rows).map(Self::Resize),
            Control::Commit { size } => Commit::new(size).map(Self::Commit),
        }
    }
}

/// The control messages a browser sends, before range checks.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Control {
    Resize { cols: u64, rows: u64 },
    Commit { size: u64 },
}

/// A control message the server sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ServerControl {
    /// The terminal is ready.
    Login,
    /// The session is over.
    Logout {
        /// Why, when it isn't that its program ended.
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

impl ServerControl {
    /// The message's name: the SSE event, and the JSON `type`.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::Logout { .. } => "logout",
        }
    }

    /// The message as a WebSocket text frame.
    ///
    /// # Panics
    /// Never: a name and a reason are always valid JSON.
    #[must_use]
    pub fn json(&self) -> String {
        serde_json::to_string(self).expect("a name and a reason are always valid JSON")
    }
}

/// A terminal size the browser asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dimensions {
    pub cols: u16,
    pub rows: u16,
}

impl Dimensions {
    /// Whole numbers from 1 to [`MAX_DIMENSION`].
    #[must_use]
    pub fn new(cols: u64, rows: u64) -> Option<Self> {
        let dimension = |value: u64| {
            u16::try_from(value)
                .ok()
                .filter(|value| (1..=MAX_DIMENSION).contains(value))
        };
        Some(Self {
            cols: dimension(cols)?,
            rows: dimension(rows)?,
        })
    }
}

/// How many characters the browser has finished rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Commit(u64);

impl Commit {
    /// A whole number up to [`MAX_FLOW_CONTROL_COMMIT`].
    #[must_use]
    pub fn new(size: u64) -> Option<Self> {
        (size <= MAX_FLOW_CONTROL_COMMIT).then_some(Self(size))
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    /// The contract shared with the TypeScript client's tests.
    const CONTRACT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../src/protocol/fixtures/messages.json"
    ));

    fn control(json: &str) -> Option<ClientEvent> {
        ClientEvent::control(json.as_bytes())
    }

    fn server_messages() -> [ServerControl; 3] {
        [
            ServerControl::Login,
            ServerControl::Logout { reason: None },
            ServerControl::Logout {
                reason: Some("ssh: connect to host db port 22: Connection refused".into()),
            },
        ]
    }

    #[test]
    fn the_shared_contract_parses() {
        let contract: Value = serde_json::from_str(CONTRACT).unwrap();
        let client = contract["clientToServer"]["control"].as_array().unwrap();
        assert_eq!(client.len(), 2);
        for message in client {
            assert!(control(&message.to_string()).is_some(), "{message}");
        }
        let input = contract["clientToServer"]["input"][0].as_str().unwrap();
        assert!(ClientEvent::input(input.as_bytes().to_vec()).is_some());

        let server: Vec<Value> = server_messages()
            .iter()
            .map(|message| serde_json::from_str(&message.json()).unwrap())
            .collect();
        assert_eq!(
            contract["serverToClient"]["control"].as_array().unwrap(),
            &server
        );
    }

    #[test]
    fn server_control_names_match_their_json_type() {
        for message in server_messages() {
            let json: Value = serde_json::from_str(&message.json()).unwrap();
            assert_eq!(json["type"], message.name());
        }
    }

    #[test]
    fn input_must_be_non_empty_and_within_the_byte_limit() {
        assert_eq!(
            ClientEvent::input(b"ls\r".to_vec()),
            Some(ClientEvent::Input(b"ls\r".to_vec()))
        );
        assert_eq!(ClientEvent::input(Vec::new()), None);
        assert!(ClientEvent::input(vec![b'a'; MAX_TERMINAL_INPUT_BYTES]).is_some());
        assert_eq!(
            ClientEvent::input(vec![b'a'; MAX_TERMINAL_INPUT_BYTES + 1]),
            None
        );
    }

    #[test]
    fn resize_takes_whole_numbers_in_range() {
        assert_eq!(
            control(r#"{"type":"resize","cols":80,"rows":24}"#),
            Some(ClientEvent::Resize(Dimensions { cols: 80, rows: 24 }))
        );
        assert_eq!(
            control(r#"{"type":"resize","cols":9999,"rows":1}"#),
            Some(ClientEvent::Resize(Dimensions {
                cols: 9999,
                rows: 1
            }))
        );
        for bad in [
            r#"{"type":"resize","cols":0,"rows":24}"#,
            r#"{"type":"resize","cols":10000,"rows":24}"#,
            r#"{"type":"resize","cols":80.5,"rows":24}"#,
            r#"{"type":"resize","cols":-1,"rows":24}"#,
            r#"{"type":"resize","cols":"80","rows":24}"#,
            r#"{"type":"resize","cols":80}"#,
            r#"{"type":"resize","cols":70000,"rows":24}"#,
        ] {
            assert_eq!(control(bad), None, "{bad}");
        }
    }

    #[test]
    fn commits_must_be_whole_numbers_up_to_the_high_watermark() {
        assert_eq!(
            control(r#"{"type":"commit","size":262144}"#),
            Some(ClientEvent::Commit(Commit(262_144)))
        );
        assert_eq!(
            control(&format!(
                r#"{{"type":"commit","size":{MAX_FLOW_CONTROL_COMMIT}}}"#
            )),
            Some(ClientEvent::Commit(Commit(MAX_FLOW_CONTROL_COMMIT)))
        );
        let over = format!(
            r#"{{"type":"commit","size":{}}}"#,
            MAX_FLOW_CONTROL_COMMIT + 1
        );
        for bad in [
            r#"{"type":"commit","size":-1}"#,
            r#"{"type":"commit","size":1.5}"#,
            r#"{"type":"commit"}"#,
            r#"{"type":"commit","size":"1"}"#,
            over.as_str(),
        ] {
            assert_eq!(control(bad), None, "{bad}");
        }
    }

    #[test]
    fn unknown_or_malformed_control_messages_are_dropped() {
        for bad in [
            "",
            "not json",
            "[]",
            r#"{"cols":80,"rows":24}"#,
            r#"{"type":"input","data":"ls"}"#,
            r#"{"type":"RESIZE","cols":80,"rows":24}"#,
        ] {
            assert_eq!(control(bad), None, "{bad}");
        }
        let oversized = format!(
            r#"{{"type":"commit","size":1,"pad":"{}"}}"#,
            "x".repeat(MAX_CONTROL_BYTES)
        );
        assert_eq!(control(&oversized), None);
    }
}
