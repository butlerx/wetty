//! The Socket.IO events a browser sends, parsed into checked types.
//!
//! Every payload arrives straight off the socket, so it may be missing, of
//! the wrong type, or out of range. Each `parse` returns `None` for anything
//! unusable, and the caller drops the event.

use serde_json::Value;

/// Most terminal input accepted in one event, in UTF-8 bytes. Socket.IO's
/// default packet ceiling, so pastes that worked before still work.
pub const MAX_TERMINAL_INPUT_BYTES: usize = 1_000_000;

/// Largest flow-control acknowledgement accepted: the server's high
/// watermark, so one acknowledgement can drain a paused window.
pub const MAX_FLOW_CONTROL_COMMIT: u64 = 2 * 1024 * 1024;

/// Largest terminal size a client may ask for, in rows or columns.
pub const MAX_DIMENSION: u16 = 9999;

/// Socket.IO event names. `src/protocol/fixtures/socket-events.json` pins them
/// and a payload for each, for the TypeScript client and this server alike.
pub mod events {
    /// Browser to server: keystrokes or a paste.
    pub const INPUT: &str = "input";
    /// Browser to server: the terminal was resized.
    pub const RESIZE: &str = "resize";
    /// Browser to server: flow-control acknowledgement.
    pub const COMMIT: &str = "commit";
    /// Server to browser: terminal output.
    pub const DATA: &str = "data";
    /// Server to browser: the login prompt is done.
    pub const LOGIN: &str = "login";
    /// Server to browser: the session ended.
    pub const LOGOUT: &str = "logout";
}

/// An event from the browser that the session acts on.
#[derive(Debug, PartialEq, Eq)]
pub enum ClientEvent {
    Input(TerminalInput),
    Resize(Dimensions),
    Commit(Commit),
}

/// Keystrokes or a paste. `Binary` input is a string of byte values
/// (xterm's mouse reports), sent to the terminal one byte per character.
#[derive(Debug, PartialEq, Eq)]
pub enum TerminalInput {
    Text(String),
    Binary(Vec<u8>),
}

impl TerminalInput {
    /// Parses the `input` event's arguments: `(input: string, binary?: boolean)`.
    #[must_use]
    pub fn parse(args: Vec<Value>) -> Option<Self> {
        let mut args = args.into_iter();
        let Some(Value::String(input)) = args.next() else {
            return None;
        };
        if input.len() > MAX_TERMINAL_INPUT_BYTES {
            return None;
        }
        match args.next() {
            None | Some(Value::Bool(false)) => Some(Self::Text(input)),
            // Node's `Buffer.from(input, 'binary')`: the low byte of each UTF-16 unit.
            #[expect(
                clippy::cast_possible_truncation,
                reason = "keeping the low byte is the encoding"
            )]
            Some(Value::Bool(true)) => Some(Self::Binary(
                input.encode_utf16().map(|unit| unit as u8).collect(),
            )),
            Some(_) => None,
        }
    }

    /// The bytes to write to the terminal.
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        match self {
            Self::Text(text) => text.into_bytes(),
            Self::Binary(bytes) => bytes,
        }
    }
}

/// A terminal size the browser asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dimensions {
    pub cols: u16,
    pub rows: u16,
}

impl Dimensions {
    /// Parses the `resize` event's `{ cols, rows }`: whole numbers from 1 to [`MAX_DIMENSION`].
    #[must_use]
    pub fn parse(args: Vec<Value>) -> Option<Self> {
        let payload = args.into_iter().next()?;
        let dimension = |key: &str| {
            payload
                .get(key)
                .and_then(Value::as_u64)
                .and_then(|value| u16::try_from(value).ok())
                .filter(|value| (1..=MAX_DIMENSION).contains(value))
        };
        Some(Self {
            cols: dimension("cols")?,
            rows: dimension("rows")?,
        })
    }
}

/// How many characters the browser has finished rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Commit(u64);

impl Commit {
    /// Parses the `commit` event's size: a whole number up to [`MAX_FLOW_CONTROL_COMMIT`].
    #[must_use]
    pub fn parse(args: Vec<Value>) -> Option<Self> {
        args.into_iter()
            .next()?
            .as_u64()
            .filter(|size| *size <= MAX_FLOW_CONTROL_COMMIT)
            .map(Self)
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// The contract shared with the TypeScript client's tests.
    const CONTRACT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../src/protocol/fixtures/socket-events.json"
    ));

    #[test]
    fn the_shared_contract_parses() {
        let contract: Value = serde_json::from_str(CONTRACT).unwrap();
        let client = contract["clientToServer"].as_object().unwrap();
        let mut names: Vec<_> = client.keys().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(names, [events::COMMIT, events::INPUT, events::RESIZE]);

        let args = |event: &str| client[event].as_array().unwrap().clone();
        assert!(TerminalInput::parse(args(events::INPUT)).is_some());
        assert!(Dimensions::parse(args(events::RESIZE)).is_some());
        assert!(Commit::parse(args(events::COMMIT)).is_some());

        let server = contract["serverToClient"].as_object().unwrap();
        for event in [events::DATA, events::LOGIN, events::LOGOUT] {
            assert!(server.contains_key(event), "{event} is not in the contract");
        }
    }

    #[test]
    fn text_input_is_accepted_with_or_without_the_binary_flag() {
        assert_eq!(
            TerminalInput::parse(vec![json!("ls\r")]),
            Some(TerminalInput::Text("ls\r".into()))
        );
        assert_eq!(
            TerminalInput::parse(vec![json!("ls"), json!(false)]),
            Some(TerminalInput::Text("ls".into()))
        );
    }

    #[test]
    fn binary_input_keeps_the_low_byte_of_each_character() {
        assert_eq!(
            TerminalInput::parse(vec![json!("\u{1b}[M\u{80}\u{ff}"), json!(true)]),
            Some(TerminalInput::Binary(vec![0x1b, b'[', b'M', 0x80, 0xff]))
        );
    }

    #[test]
    fn input_that_is_not_a_string_or_has_a_bad_flag_is_dropped() {
        assert_eq!(TerminalInput::parse(vec![]), None);
        assert_eq!(TerminalInput::parse(vec![json!(42)]), None);
        assert_eq!(TerminalInput::parse(vec![json!("ls"), json!("yes")]), None);
    }

    #[test]
    fn input_over_the_byte_limit_is_dropped_counting_utf8_bytes() {
        let at_limit = "a".repeat(MAX_TERMINAL_INPUT_BYTES);
        assert!(TerminalInput::parse(vec![json!(at_limit)]).is_some());
        // Under the limit in characters, over it in bytes.
        let multibyte = "é".repeat(MAX_TERMINAL_INPUT_BYTES / 2 + 1);
        assert_eq!(TerminalInput::parse(vec![json!(multibyte)]), None);
    }

    #[test]
    fn dimensions_must_be_whole_numbers_in_range() {
        assert_eq!(
            Dimensions::parse(vec![json!({"cols": 80, "rows": 24})]),
            Some(Dimensions { cols: 80, rows: 24 })
        );
        assert_eq!(
            Dimensions::parse(vec![json!({"cols": 9999, "rows": 1})]),
            Some(Dimensions {
                cols: 9999,
                rows: 1
            })
        );
        for bad in [
            json!(null),
            json!("80x24"),
            json!({"cols": 0, "rows": 24}),
            json!({"cols": 80, "rows": 10_000}),
            json!({"cols": 80.5, "rows": 24}),
            json!({"cols": -1, "rows": 24}),
            json!({"cols": "80", "rows": 24}),
            json!({"rows": 24}),
        ] {
            assert_eq!(Dimensions::parse(vec![bad.clone()]), None, "{bad}");
        }
        assert_eq!(Dimensions::parse(vec![]), None);
    }

    #[test]
    fn commits_must_be_non_negative_whole_numbers_up_to_the_high_watermark() {
        assert_eq!(
            Commit::parse(vec![json!(131_072)]).map(Commit::get),
            Some(131_072)
        );
        assert_eq!(
            Commit::parse(vec![json!(MAX_FLOW_CONTROL_COMMIT)]).map(Commit::get),
            Some(MAX_FLOW_CONTROL_COMMIT)
        );
        for bad in [
            json!(-1),
            json!(1.5),
            json!("10"),
            json!(MAX_FLOW_CONTROL_COMMIT + 1),
            json!(null),
        ] {
            assert_eq!(Commit::parse(vec![bad.clone()]), None, "{bad}");
        }
    }
}
