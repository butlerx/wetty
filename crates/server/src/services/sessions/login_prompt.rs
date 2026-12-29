//! Asking the browser for a username when nothing else names one.

use tokio::sync::mpsc;

use super::{Client, Incoming};
use crate::models::{ClientEvent, SessionEnd};

/// The longest username accepted, in characters.
const MAX_USERNAME: usize = 256;
const PROMPT: &str = "Enter your username: ";

/// Prompts for a username, echoing what is typed, until Enter.
///
/// # Errors
/// The [`SessionEnd`] if the browser leaves, presses Ctrl-C or Ctrl-D, or
/// types more than [`MAX_USERNAME`] characters.
pub async fn ask<C: Client>(
    client: &C,
    inbox: &mut mpsc::Receiver<Incoming>,
) -> Result<String, SessionEnd> {
    let gone = |_| SessionEnd::SocketDisconnect;
    client.data(PROMPT).map_err(gone)?;
    let mut name = String::new();
    loop {
        let text = match inbox.recv().await {
            None | Some(Incoming::Disconnected) => return Err(SessionEnd::SocketDisconnect),
            Some(Incoming::Event(ClientEvent::Input(bytes))) => {
                String::from_utf8_lossy(&bytes).into_owned()
            }
            // Resizes and commits mean nothing here.
            Some(Incoming::Event(_)) => continue,
        };
        // Arrow and function keys: escape sequences, not part of a name.
        if text.starts_with('\u{1b}') {
            continue;
        }
        let mut echo = String::new();
        let outcome = text.chars().find_map(|c| match c {
            '\r' | '\n' => Some(Ok(())),
            '\u{3}' | '\u{4}' => Some(Err(SessionEnd::LoginRejected)),
            '\u{7f}' | '\u{8}' => {
                if name.pop().is_some() {
                    echo.push_str("\u{8} \u{8}");
                }
                None
            }
            c if c.is_control() => None,
            _ if name.chars().count() >= MAX_USERNAME => {
                tracing::warn!("interactive login input exceeded the username limit");
                Some(Err(SessionEnd::LoginRejected))
            }
            c => {
                name.push(c);
                echo.push(c);
                None
            }
        });
        if outcome.is_some() {
            echo.push_str("\r\n");
        }
        client.data(&echo).map_err(gone)?;
        match outcome {
            Some(Ok(())) => return Ok(name),
            Some(Err(end)) => return Err(end),
            None => {}
        }
    }
}

/// Remote SSH password input is separate from the browser's PAM authentication.
/// Never echo or log it, and bound the amount retained in memory.
pub async fn ask_password<C: Client>(
    client: &C,
    inbox: &mut mpsc::Receiver<Incoming>,
) -> Result<String, SessionEnd> {
    client
        .data("Remote SSH password: ")
        .map_err(|_| SessionEnd::SocketDisconnect)?;
    let mut password = String::new();
    loop {
        let bytes = match inbox.recv().await {
            None | Some(Incoming::Disconnected) => return Err(SessionEnd::SocketDisconnect),
            Some(Incoming::Event(ClientEvent::Input(bytes))) => bytes,
            Some(Incoming::Event(_)) => continue,
        };
        let text = String::from_utf8(bytes).map_err(|_| SessionEnd::LoginRejected)?;
        if text.starts_with('\u{1b}') {
            continue;
        }
        for character in text.chars() {
            match character {
                '\r' | '\n' => {
                    client
                        .data("\r\n")
                        .map_err(|_| SessionEnd::SocketDisconnect)?;
                    return Ok(password);
                }
                '\u{3}' | '\u{4}' => return Err(SessionEnd::LoginRejected),
                '\u{7f}' | '\u{8}' => {
                    password.pop();
                }
                character if character.is_control() => {}
                character if password.len() + character.len_utf8() <= 1024 => {
                    password.push(character);
                }
                _ => return Err(SessionEnd::LoginRejected),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::services::sessions::Gone;

    #[derive(Default)]
    struct Screen(Mutex<String>);

    impl Client for Screen {
        fn data(&self, text: &str) -> Result<(), Gone> {
            self.0.lock().expect("screen lock").push_str(text);
            Ok(())
        }
        fn login(&self) -> Result<(), Gone> {
            Ok(())
        }
        fn logout(&self) {}
    }

    async fn type_keys(keys: &[&str]) -> (Result<String, SessionEnd>, String) {
        let (tx, mut rx) = mpsc::channel(16);
        for key in keys {
            tx.send(Incoming::Event(ClientEvent::Input(key.as_bytes().to_vec())))
                .await
                .expect("queued");
        }
        drop(tx);
        let screen = Screen::default();
        let result = ask(&screen, &mut rx).await;
        (result, screen.0.into_inner().expect("screen lock"))
    }

    #[tokio::test]
    async fn the_name_typed_before_enter_is_returned_and_echoed() {
        let (result, screen) = type_keys(&["a", "l", "ice", "\r"]).await;
        assert_eq!(result, Ok("alice".into()));
        assert_eq!(screen, "Enter your username: alice\r\n");
    }

    #[tokio::test]
    async fn backspace_removes_the_last_character() {
        let (result, screen) = type_keys(&[
            "bobx", "\u{7f}", "\u{7f}", "\u{7f}", "\u{7f}", "\u{7f}", "eve\r",
        ])
        .await;
        assert_eq!(result, Ok("eve".into()));
        assert!(screen.ends_with("eve\r\n"));
    }

    #[tokio::test]
    async fn escape_sequences_and_control_characters_are_ignored() {
        let (result, _) = type_keys(&["\u{1b}[A", "a\u{1}b", "\r"]).await;
        assert_eq!(result, Ok("ab".into()));
    }

    #[tokio::test]
    async fn ctrl_c_abandons_the_login() {
        let (result, _) = type_keys(&["al", "\u{3}"]).await;
        assert_eq!(result, Err(SessionEnd::LoginRejected));
    }

    #[tokio::test]
    async fn an_overlong_name_is_refused() {
        let (result, _) = type_keys(&[&"a".repeat(MAX_USERNAME + 1)]).await;
        assert_eq!(result, Err(SessionEnd::LoginRejected));
    }

    #[tokio::test]
    async fn the_browser_leaving_ends_the_prompt() {
        let (result, _) = type_keys(&["al"]).await;
        assert_eq!(result, Err(SessionEnd::SocketDisconnect));
    }
}
