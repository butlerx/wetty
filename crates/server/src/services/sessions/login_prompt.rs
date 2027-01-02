//! Asking the browser for what a login needs: a username when nothing else names
//! one, then the SSH server's passwords, codes and passphrases.

use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::timeout;

use super::{Client, Incoming};
use crate::models::{ClientEvent, Dimensions, SessionEnd};
use crate::services::backends::{Prompter, Terminal};
use crate::services::commands::escape_username;

/// The longest username accepted, in characters.
const MAX_USERNAME: usize = 256;
/// The longest answer to an SSH server's prompt, in characters.
const MAX_ANSWER: usize = 1024;
/// The most input taken while asking for one thing, in bytes. Deleted characters
/// count too: each is echoed, whether or not it stays in the answer.
const MAX_TYPED: usize = 16 * 1024;
/// How long the visitor may take over a username, however often it is asked for.
const USERNAME_TIMEOUT: Duration = Duration::from_secs(600);
/// The most input kept from before the terminal opened, in bytes.
const MAX_EARLY_INPUT: usize = 4096;
const PROMPT: &str = "Enter your username: ";
const CTRL_C: &[u8] = b"\x03";

/// The username already `named`, or else the one the visitor types. An empty
/// one is asked for again, unless `optional`: the page's host then decides.
///
/// # Errors
/// As for [`ask`], and [`SessionEnd::LoginRejected`] after [`USERNAME_TIMEOUT`].
pub async fn settle<C: Client>(
    client: &C,
    inbox: &mut mpsc::Receiver<Incoming>,
    named: Option<String>,
    optional: bool,
) -> Result<String, SessionEnd> {
    if let Some(user) = named.filter(|user| optional || !user.is_empty()) {
        return Ok(user);
    }
    let asking = async {
        let mut allowance = MAX_TYPED;
        loop {
            let user = escape_username(&ask(client, inbox, &mut allowance).await?);
            if optional || !user.is_empty() {
                return Ok(user);
            }
        }
    };
    timeout(USERNAME_TIMEOUT, asking).await.unwrap_or_else(|_| {
        client.logout(Some("No username was entered in time"));
        Err(SessionEnd::LoginRejected)
    })
}

/// Prompts for a username, echoing what is typed, until Enter.
///
/// # Errors
/// The [`SessionEnd`] if the browser leaves, presses Ctrl-C or Ctrl-D, or
/// types more than [`MAX_USERNAME`] characters or uses up the `allowance`.
async fn ask<C: Client>(
    client: &C,
    inbox: &mut mpsc::Receiver<Incoming>,
    allowance: &mut usize,
) -> Result<String, SessionEnd> {
    client
        .data(PROMPT)
        .map_err(|_| SessionEnd::SocketDisconnect)?;
    read_line(client, inbox, true, MAX_USERNAME, allowance, &mut None).await
}

/// Reads until Enter. What is typed is never logged, and is shown only if
/// `echo` is set. What is typed is taken from `allowance`, in bytes, and more
/// than that ends the login. The last resize seen is left in `dimensions`.
async fn read_line<C: Client>(
    client: &C,
    inbox: &mut mpsc::Receiver<Incoming>,
    echo: bool,
    limit: usize,
    allowance: &mut usize,
    dimensions: &mut Option<Dimensions>,
) -> Result<String, SessionEnd> {
    let gone = |_| SessionEnd::SocketDisconnect;
    let mut line = String::new();
    loop {
        let text = match inbox.recv().await {
            None | Some(Incoming::Disconnected) => return Err(SessionEnd::SocketDisconnect),
            Some(Incoming::Event(ClientEvent::Input(bytes))) => {
                let Some(left) = allowance.checked_sub(bytes.len()) else {
                    tracing::warn!("too much input while asking for a login");
                    return Err(SessionEnd::LoginRejected);
                };
                *allowance = left;
                String::from_utf8_lossy(&bytes).into_owned()
            }
            Some(Incoming::Event(ClientEvent::Resize(size))) => {
                *dimensions = Some(size);
                continue;
            }
            // Commits mean nothing here.
            Some(Incoming::Event(_)) => continue,
        };
        // Arrow and function keys: escape sequences, not part of an answer.
        if text.starts_with('\u{1b}') {
            continue;
        }
        let mut shown = String::new();
        let outcome = text.chars().find_map(|c| match c {
            '\r' | '\n' => Some(Ok(())),
            '\u{3}' | '\u{4}' => Some(Err(SessionEnd::LoginRejected)),
            '\u{7f}' | '\u{8}' => {
                if line.pop().is_some() && echo {
                    shown.push_str("\u{8} \u{8}");
                }
                None
            }
            c if c.is_control() => None,
            _ if line.chars().count() >= limit => {
                tracing::warn!("interactive login input exceeded the limit");
                Some(Err(SessionEnd::LoginRejected))
            }
            c => {
                line.push(c);
                if echo {
                    shown.push(c);
                }
                None
            }
        });
        if outcome.is_some() {
            shown.push_str("\r\n");
        }
        if !shown.is_empty() {
            client.data(&shown).map_err(gone)?;
        }
        match outcome {
            Some(Ok(())) => return Ok(line),
            Some(Err(end)) => return Err(end),
            None => {}
        }
    }
}

/// What the browser sent before the terminal was ready for it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Early {
    input: Vec<u8>,
    dimensions: Option<Dimensions>,
}

impl Early {
    /// Passes it on, now that there is a terminal.
    pub fn replay(self, terminal: &Terminal) {
        if let Some(dimensions) = self.dimensions {
            terminal.resize(dimensions);
        }
        if !self.input.is_empty() && terminal.write(self.input).is_err() {
            tracing::warn!("input typed before the terminal opened was dropped");
        }
    }
}

/// The person at the browser, while an SSH login is in progress.
pub struct Visitor<'a, C> {
    client: &'a C,
    inbox: &'a mut mpsc::Receiver<Incoming>,
    early: Early,
}

impl<'a, C: Client> Visitor<'a, C> {
    pub fn new(client: &'a C, inbox: &'a mut mpsc::Receiver<Incoming>) -> Self {
        Self::resume(client, inbox, Early::default())
    }

    /// Goes on after another one, with what the browser had sent by then.
    pub fn resume(client: &'a C, inbox: &'a mut mpsc::Receiver<Incoming>, early: Early) -> Self {
        Self {
            client,
            inbox,
            early,
        }
    }

    pub fn into_early(self) -> Early {
        self.early
    }
}

impl<C: Client> Prompter for Visitor<'_, C> {
    fn show(&mut self, text: &str) -> Result<(), SessionEnd> {
        self.client
            .data(text)
            .map_err(|_| SessionEnd::SocketDisconnect)
    }

    async fn ask(&mut self, prompt: &str, echo: bool) -> Result<String, SessionEnd> {
        // Keys pressed before the question can't have been the answer to it.
        self.early.input.clear();
        self.show(prompt)?;
        read_line(
            self.client,
            self.inbox,
            echo,
            MAX_ANSWER,
            &mut { MAX_TYPED },
            &mut self.early.dimensions,
        )
        .await
    }

    fn size(&self) -> Option<Dimensions> {
        self.early.dimensions
    }

    async fn attend<T: Send>(
        &mut self,
        work: impl Future<Output = T> + Send,
    ) -> Result<T, SessionEnd> {
        tokio::pin!(work);
        loop {
            tokio::select! {
                biased;
                result = &mut work => return Ok(result),
                incoming = self.inbox.recv() => match incoming {
                    None | Some(Incoming::Disconnected) => return Err(SessionEnd::SocketDisconnect),
                    Some(Incoming::Event(ClientEvent::Input(input))) if input == CTRL_C => {
                        return Err(SessionEnd::LoginRejected);
                    }
                    Some(Incoming::Event(ClientEvent::Input(input))) => {
                        if self.early.input.len() + input.len() <= MAX_EARLY_INPUT {
                            self.early.input.extend(input);
                        }
                    }
                    Some(Incoming::Event(ClientEvent::Resize(dimensions))) => {
                        self.early.dimensions = Some(dimensions);
                    }
                    Some(Incoming::Event(ClientEvent::Commit(_))) => {}
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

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
        fn logout(&self, _reason: Option<&str>) {}
    }

    async fn type_keys(keys: &[&str]) -> (Result<String, SessionEnd>, String) {
        settle_with(None, false, keys).await
    }

    async fn settle_with(
        named: Option<&str>,
        optional: bool,
        keys: &[&str],
    ) -> (Result<String, SessionEnd>, String) {
        let (tx, mut rx) = mpsc::channel(16);
        for key in keys {
            tx.send(Incoming::Event(ClientEvent::Input(key.as_bytes().to_vec())))
                .await
                .expect("queued");
        }
        drop(tx);
        let screen = Screen::default();
        let result = settle(&screen, &mut rx, named.map(str::to_owned), optional).await;
        (result, screen.0.into_inner().expect("screen lock"))
    }

    #[tokio::test]
    async fn the_name_typed_before_enter_is_returned_and_echoed() {
        let (result, screen) = type_keys(&["a", "l", "ice", "\r"]).await;
        assert_eq!(result, Ok("alice".into()));
        assert_eq!(screen, "Enter your username: alice\r\n");
    }

    #[tokio::test]
    async fn an_empty_name_is_asked_for_again() {
        // The second has no character an account name may contain.
        let (result, screen) = type_keys(&["\r", "!!\r", "alice\r"]).await;
        assert_eq!(result, Ok("alice".into()));
        assert_eq!(
            screen,
            "Enter your username: \r\nEnter your username: !!\r\nEnter your username: alice\r\n"
        );
        let (result, screen) = settle_with(Some(""), false, &["bob\r"]).await;
        assert_eq!(result, Ok("bob".into()));
        assert_eq!(screen, "Enter your username: bob\r\n");
    }

    #[tokio::test]
    async fn a_usable_name_is_not_asked_for_and_the_pages_host_needs_none() {
        let (result, screen) = settle_with(Some("alice"), false, &[]).await;
        assert_eq!((result, screen.as_str()), (Ok("alice".into()), ""));
        let (result, screen) = settle_with(None, true, &["\r"]).await;
        assert_eq!(result, Ok(String::new()));
        assert_eq!(screen, "Enter your username: \r\n");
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
    async fn typing_and_deleting_for_ever_is_refused() {
        // Neither leaves anything in the name, and both are echoed.
        for keys in ["x\u{7f}", "\r"] {
            let message = keys.repeat(1024 / keys.len());
            let (tx, mut rx) = mpsc::channel(64);
            for _ in 0..=MAX_TYPED / message.len() {
                tx.send(input(&message)).await.expect("queued");
            }
            let screen = Screen::default();
            let result = settle(&screen, &mut rx, None, false).await;
            assert_eq!(result, Err(SessionEnd::LoginRejected), "{keys:?}");
            let echoed = screen.0.into_inner().expect("screen lock").len();
            assert!(echoed <= 4 * MAX_TYPED, "{echoed} bytes for {keys:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_username_nobody_enters_is_not_waited_for_for_ever() {
        let (_tx, mut rx) = mpsc::channel(1);
        let result = settle(&Screen::default(), &mut rx, None, false).await;
        assert_eq!(result, Err(SessionEnd::LoginRejected));
    }

    #[tokio::test]
    async fn the_browser_leaving_ends_the_prompt() {
        let (result, _) = type_keys(&["al"]).await;
        assert_eq!(result, Err(SessionEnd::SocketDisconnect));
    }

    fn input(text: &str) -> Incoming {
        Incoming::Event(ClientEvent::Input(text.as_bytes().to_vec()))
    }

    #[tokio::test]
    async fn a_hidden_answer_is_not_shown_and_earlier_keys_are_not_part_of_it() {
        let (tx, mut rx) = mpsc::channel(16);
        let screen = Screen::default();
        let mut visitor = Visitor::new(&screen, &mut rx);
        tx.send(input("too early\r")).await.expect("queued");
        visitor
            .attend(tokio::time::sleep(Duration::from_millis(50)))
            .await
            .expect("still here");
        tx.send(input("secrex\u{7f}t\r")).await.expect("queued");
        assert_eq!(visitor.ask("Password: ", false).await, Ok("secret".into()));
        assert_eq!(visitor.into_early(), Early::default());
        assert_eq!(
            screen.0.into_inner().expect("screen lock"),
            "Password: \r\n"
        );
    }

    #[tokio::test]
    async fn waiting_ends_when_the_browser_leaves_or_ctrl_c_is_pressed() {
        for (event, end) in [
            (Incoming::Disconnected, SessionEnd::SocketDisconnect),
            (input("\u{3}"), SessionEnd::LoginRejected),
        ] {
            let (tx, mut rx) = mpsc::channel(16);
            let screen = Screen::default();
            tx.send(event).await.expect("queued");
            let mut visitor = Visitor::new(&screen, &mut rx);
            assert_eq!(visitor.attend(std::future::pending::<()>()).await, Err(end));
        }
    }

    #[tokio::test]
    async fn keys_and_resizes_from_before_the_terminal_opened_are_kept_for_it() {
        let size = Dimensions {
            cols: 101,
            rows: 33,
        };
        let (tx, mut rx) = mpsc::channel(16);
        let screen = Screen::default();
        tx.send(input("ls\r")).await.expect("queued");
        tx.send(Incoming::Event(ClientEvent::Resize(size)))
            .await
            .expect("queued");
        let mut visitor = Visitor::new(&screen, &mut rx);
        visitor
            .attend(tokio::time::sleep(Duration::from_millis(50)))
            .await
            .expect("still here");
        assert_eq!(
            visitor.into_early(),
            Early {
                input: b"ls\r".to_vec(),
                dimensions: Some(size)
            }
        );
    }
}
