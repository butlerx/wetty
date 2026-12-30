//! Whole logins against an SSH server running in the test.
#![allow(unknown_lints, clippy::unused_async_trait_impl)]

use std::borrow::Cow;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use russh::keys::ssh_key::{LineEnding, private::Ed25519Keypair};
use russh::keys::{PrivateKey, PublicKey};
use russh::server::{self, Auth, Msg, Session};
use russh::{Channel, ChannelId, MethodKind, MethodSet};
use tokio::net::TcpListener;

use super::*;
use crate::config::{CommandConfig, Secret, SshConfig};
use crate::models::SessionEnd;

const PASSWORD: &str = "correct horse";
const CODE: &str = "123456";

/// What the server lets in.
#[derive(Clone, Default)]
struct Rules {
    methods: Vec<MethodKind>,
    /// Ask for a code after a correct password.
    second_factor: bool,
    key: Option<PublicKey>,
    banner: Option<String>,
    /// Accept certificates signed by this key.
    authority: Option<PublicKey>,
}

#[derive(Clone)]
struct Account {
    rules: Rules,
    password_ok: bool,
}

impl Account {
    fn reject(&self) -> Auth {
        Auth::Reject {
            proceed_with_methods: Some(MethodSet::from(&self.rules.methods[..])),
            partial_success: false,
        }
    }
}

impl server::Handler for Account {
    type Error = russh::Error;

    async fn authentication_banner(&mut self) -> Result<Option<String>, Self::Error> {
        Ok(self.rules.banner.clone())
    }

    async fn auth_none(&mut self, _user: &str) -> Result<Auth, Self::Error> {
        Ok(self.reject())
    }

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        if user != "alice" || password != PASSWORD {
            return Ok(self.reject());
        }
        self.password_ok = true;
        Ok(if self.rules.second_factor {
            Auth::Reject {
                proceed_with_methods: Some(MethodSet::from(&[MethodKind::KeyboardInteractive][..])),
                partial_success: true,
            }
        } else {
            Auth::Accept
        })
    }

    async fn auth_publickey_offered(
        &mut self,
        _user: &str,
        offer: server::PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        let wanted = self
            .rules
            .key
            .as_ref()
            .is_some_and(|key| key.key_data() == offer.public_key.key_data());
        // A certificate's own key is offered here before the certificate.
        let wanted = wanted || self.rules.authority.is_some();
        Ok(if wanted { Auth::Accept } else { self.reject() })
    }

    async fn auth_publickey(
        &mut self,
        _user: &str,
        key: server::VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let wanted = self
            .rules
            .key
            .as_ref()
            .is_some_and(|wanted| wanted.key_data() == key.public_key.key_data());
        Ok(if wanted { Auth::Accept } else { self.reject() })
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        _user: &str,
        _submethods: &str,
        response: Option<server::Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        let (prompt, wanted) = if self.password_ok {
            (("Code: ", true), CODE)
        } else {
            (("Password: ", false), PASSWORD)
        };
        let Some(mut response) = response else {
            return Ok(Auth::Partial {
                name: "".into(),
                instructions: "Sign in to continue".into(),
                prompts: Cow::Owned(vec![(prompt.0.into(), prompt.1)]),
            });
        };
        let answered = response
            .next()
            .is_some_and(|text| text == wanted.as_bytes());
        Ok(if answered {
            Auth::Accept
        } else {
            self.reject()
        })
    }

    async fn channel_open_session(
        &mut self,
        _channel: Channel<Msg>,
        reply: server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        _columns: u32,
        _rows: u32,
        _width: u32,
        _height: u32,
        _modes: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        session.data(channel, "welcome")
    }

    async fn env_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        value: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.data(channel, format!("{name}={value};"))
    }

    /// `exit` ends as a shell does; anything else is repeated back.
    async fn exec_request(
        &mut self,
        channel: ChannelId,
        command: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        if command == b"exit" {
            session.exit_status_request(channel, 0)?;
            session.close(channel)
        } else {
            session.data(channel, command.to_vec())
        }
    }

    async fn auth_openssh_certificate(
        &mut self,
        _user: &str,
        certificate: &keys::Certificate,
    ) -> Result<Auth, Self::Error> {
        let trusted = self
            .rules
            .authority
            .as_ref()
            .is_some_and(|key| key.key_data() == certificate.signature_key());
        Ok(if trusted { Auth::Accept } else { self.reject() })
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _originator: &str,
        _originator_port: u32,
        reply: server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        let port = u16::try_from(port).expect("a port");
        let mut target = tokio::net::TcpStream::connect((host, port)).await?;
        reply.accept().await;
        tokio::spawn(async move {
            let _ = tokio::io::copy_bidirectional(&mut channel.into_stream(), &mut target).await;
        });
        Ok(())
    }
}

fn key(seed: u8) -> PrivateKey {
    PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]))
}

/// A running server, its client configuration and a folder for its files.
struct Fixture {
    folder: PathBuf,
    config: CommandConfig,
    connections: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

async fn listen(
    listener: TcpListener,
    host_key: PrivateKey,
    rules: Rules,
    connections: Arc<AtomicUsize>,
) {
    let mut config = server::Config::default();
    config.methods = MethodSet::from(&rules.methods[..]);
    config.keys = vec![host_key];
    config.auth_rejection_time = Duration::ZERO;
    let config = Arc::new(config);
    while let Ok((stream, _)) = listener.accept().await {
        connections.fetch_add(1, Ordering::Relaxed);
        let account = Account {
            rules: rules.clone(),
            password_ok: false,
        };
        let config = Arc::clone(&config);
        tokio::spawn(async move {
            if let Ok(session) = server::run_stream(config, stream, account).await {
                let _ = session.await;
            }
        });
    }
}

impl Fixture {
    async fn new(auth: &str, rules: Rules) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let folder = std::env::temp_dir().join(format!(
            "wetty-ssh-server-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&folder).expect("folder");
        // Never reach for the agent of whoever runs the tests.
        let ssh_config = folder.join("config");
        let known_hosts = folder.join("ssh/known_hosts");
        std::fs::write(
            &ssh_config,
            format!(
                "IdentityAgent none\nIdentityFile none\nGlobalKnownHostsFile none\nUserKnownHostsFile {}\n",
                known_hosts.display()
            ),
        )
        .expect("config");
        let connections = Arc::new(AtomicUsize::new(0));
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("listener");
        let port = listener.local_addr().expect("address").port();
        let task = tokio::spawn(listen(listener, key(1), rules, Arc::clone(&connections)));
        let config = CommandConfig {
            ssh: SshConfig {
                user: Some("alice".into()),
                host: "127.0.0.1".into(),
                auth: auth.into(),
                port,
                known_hosts: None,
                allow_remote_hosts: false,
                allow_remote_command: false,
                pass: None,
                key: None,
                config: Some(ssh_config.to_string_lossy().into_owned()),
            },
            command: "login".into(),
            force_ssh: true,
        };
        Self {
            folder,
            config,
            connections,
            task,
        }
    }

    /// Puts settings before those already in the OpenSSH configuration.
    fn configure(&mut self, settings: &str) {
        let path = self.folder.join("config");
        let rest = std::fs::read_to_string(&path).expect("config");
        std::fs::write(&path, format!("{settings}{rest}")).expect("config");
    }

    async fn password(rules: Rules) -> Self {
        Self::new(
            "password",
            Rules {
                methods: vec![MethodKind::Password],
                ..rules
            },
        )
        .await
    }

    /// Adds a private key that needs a passphrase.
    fn encrypted_key(&mut self, seed: u8, passphrase: &str) -> PathBuf {
        let path = self.folder.join("id");
        let encrypted = key(seed)
            .encrypt(
                &mut keys::ssh_key::rand_core::UnwrapErr(getrandom::SysRng),
                passphrase,
            )
            .expect("encrypts")
            .to_openssh(LineEnding::LF)
            .expect("encodes");
        std::fs::write(&path, encrypted.as_bytes()).expect("key file");
        self.config.ssh.key = Some(path.to_string_lossy().into_owned());
        path
    }

    async fn login(&self, answers: &[&str]) -> (Result<Spawned, BackendError>, String) {
        let mut script = Script {
            answers: answers.iter().map(|answer| (*answer).to_owned()).collect(),
            screen: String::new(),
        };
        let result = timeout(
            Duration::from_secs(20),
            spawn(
                &self.config,
                &commands::Connection::default(),
                "alice",
                &mut script,
            ),
        )
        .await
        .expect("login finishes");
        (result, script.screen)
    }

    fn known_hosts(&self) -> String {
        std::fs::read_to_string(self.folder.join("ssh/known_hosts")).unwrap_or_default()
    }
}

/// Answers prompts in order, keeping what the visitor would see. An answer is
/// shown as `<visible>` or `<hidden>`, whichever the prompt asked for.
struct Script {
    answers: VecDeque<String>,
    screen: String,
}

impl Prompter for Script {
    fn show(&mut self, text: &str) -> Result<(), SessionEnd> {
        self.screen.push_str(text);
        Ok(())
    }

    async fn ask(&mut self, prompt: &str, echo: bool) -> Result<String, SessionEnd> {
        self.screen.push_str(prompt);
        self.screen.push_str(if echo {
            "<visible>\r\n"
        } else {
            "<hidden>\r\n"
        });
        self.answers.pop_front().ok_or(SessionEnd::LoginRejected)
    }

    async fn attend<T: Send>(
        &mut self,
        work: impl Future<Output = T> + Send,
    ) -> Result<T, SessionEnd> {
        Ok(work.await)
    }
}

fn added(server: &Fixture) -> String {
    format!(
        "Warning: Permanently added '[127.0.0.1]:{}' (ED25519) to the list of known hosts.\r\n",
        server.config.ssh.port
    )
}

#[tokio::test]
async fn a_wrong_password_is_asked_for_again_on_the_same_connection() {
    let server = Fixture::password(Rules::default()).await;
    let (result, screen) = server.login(&["wrong", PASSWORD]).await;
    let mut terminal = result.expect("signs in");
    assert_eq!(
        screen,
        format!(
            "{}alice@127.0.0.1's password: <hidden>\r\n\
             Permission denied, please try again.\r\n\
             alice@127.0.0.1's password: <hidden>\r\n",
            added(&server)
        )
    );
    assert_eq!(server.connections.load(Ordering::Relaxed), 1);
    assert_eq!(terminal.output.recv().await.as_deref(), Some("welcome"));
}

#[tokio::test]
async fn three_wrong_passwords_end_the_login() {
    let server = Fixture::password(Rules::default()).await;
    let (result, screen) = server.login(&["1", "2", "3", PASSWORD]).await;
    assert_eq!(
        result.err().expect("refused").to_string(),
        "alice@127.0.0.1: Permission denied (password)."
    );
    assert_eq!(screen.matches("'s password: ").count(), 3);
}

#[tokio::test]
async fn giving_up_at_the_prompt_ends_the_login() {
    let server = Fixture::password(Rules::default()).await;
    let (result, _) = server.login(&[]).await;
    assert!(matches!(
        result,
        Err(BackendError::Abandoned(SessionEnd::LoginRejected))
    ));
}

#[tokio::test]
async fn a_configured_password_never_prompts_and_is_sent_once() {
    let mut server = Fixture::password(Rules::default()).await;
    server.config.ssh.pass = Some(Secret::new(PASSWORD.into()));
    let (result, screen) = server.login(&[]).await;
    assert!(result.is_ok());
    assert_eq!(screen, added(&server));
    server.config.ssh.pass = Some(Secret::new("wrong".into()));
    let (result, screen) = server.login(&[]).await;
    assert!(matches!(
        result,
        Err(BackendError::Ssh(SshBackendError::PermissionDenied { .. }))
    ));
    assert_eq!(screen, "");
}

#[tokio::test]
async fn a_second_factor_is_asked_for_after_the_password() {
    let server = Fixture::new(
        "password,keyboard-interactive",
        Rules {
            methods: vec![MethodKind::Password],
            second_factor: true,
            ..Rules::default()
        },
    )
    .await;
    let (result, screen) = server.login(&[PASSWORD, CODE]).await;
    assert!(result.is_ok());
    assert!(
        screen.ends_with(
            "password: <hidden>\r\nSign in to continue\r\n(alice@127.0.0.1) Code: <visible>\r\n"
        ),
        "{screen}"
    );
}

#[tokio::test]
async fn a_configured_password_answers_a_keyboard_interactive_password_prompt() {
    let mut server = Fixture::new(
        "keyboard-interactive",
        Rules {
            methods: vec![MethodKind::KeyboardInteractive],
            ..Rules::default()
        },
    )
    .await;
    let (result, screen) = server.login(&["wrong", PASSWORD]).await;
    assert!(result.is_ok());
    assert_eq!(
        screen
            .matches("(alice@127.0.0.1) Password: <hidden>")
            .count(),
        2
    );
    server.config.ssh.pass = Some(Secret::new(PASSWORD.into()));
    let (result, screen) = server.login(&[]).await;
    assert!(result.is_ok());
    assert!(!screen.contains("Password:"), "{screen}");
}

#[tokio::test]
async fn a_method_the_server_does_not_offer_is_not_asked_about() {
    let server = Fixture::new(
        "password",
        Rules {
            methods: vec![MethodKind::KeyboardInteractive],
            ..Rules::default()
        },
    )
    .await;
    let (result, screen) = server.login(&[PASSWORD]).await;
    assert_eq!(
        result.err().expect("refused").to_string(),
        "alice@127.0.0.1: Permission denied (keyboard-interactive)."
    );
    assert_eq!(screen, added(&server));
}

#[tokio::test]
async fn a_key_passphrase_is_asked_for_until_it_is_right() {
    let mut server = Fixture::new(
        "publickey",
        Rules {
            methods: vec![MethodKind::PublicKey],
            key: Some(key(2).public_key().clone()),
            ..Rules::default()
        },
    )
    .await;
    let path = server.encrypted_key(2, "open sesame");
    let (result, screen) = server.login(&["wrong", "open sesame"]).await;
    assert!(result.is_ok(), "{:?}", result.err());
    let prompt = format!(
        "Enter passphrase for key '{}': <hidden>\r\n",
        path.display()
    );
    assert_eq!(screen, format!("{}{prompt}{prompt}", added(&server)));
}

#[tokio::test]
async fn a_passphrase_is_not_asked_for_when_the_server_refuses_the_key() {
    let mut server = Fixture::new(
        "publickey,password",
        Rules {
            methods: vec![MethodKind::PublicKey, MethodKind::Password],
            key: Some(key(3).public_key().clone()),
            ..Rules::default()
        },
    )
    .await;
    server.encrypted_key(2, "open sesame");
    let (result, screen) = server.login(&[PASSWORD]).await;
    assert!(result.is_ok());
    assert!(!screen.contains("passphrase"), "{screen}");
}

#[tokio::test]
async fn an_empty_passphrase_moves_on_to_the_password() {
    let mut server = Fixture::new(
        "publickey,password",
        Rules {
            methods: vec![MethodKind::PublicKey, MethodKind::Password],
            key: Some(key(2).public_key().clone()),
            ..Rules::default()
        },
    )
    .await;
    server.encrypted_key(2, "open sesame");
    let (result, screen) = server.login(&["", PASSWORD]).await;
    assert!(result.is_ok());
    assert_eq!(screen.matches("passphrase").count(), 1);
}

#[tokio::test]
async fn the_server_banner_is_shown_before_the_first_prompt() {
    let server = Fixture::password(Rules {
        banner: Some("Authorised use only\x1b[2J\n".into()),
        ..Rules::default()
    })
    .await;
    let (result, screen) = server.login(&[PASSWORD]).await;
    assert!(result.is_ok());
    assert_eq!(
        screen,
        format!(
            "{}Authorised use only[2J\r\nalice@127.0.0.1's password: <hidden>\r\n",
            added(&server)
        )
    );
}

#[tokio::test]
async fn a_first_host_key_is_remembered_and_a_changed_one_refused_before_any_prompt() {
    let server = Fixture::password(Rules::default()).await;
    let (result, screen) = server.login(&[PASSWORD]).await;
    assert!(result.is_ok());
    assert!(screen.starts_with(&added(&server)));
    let recorded = server.known_hosts();
    assert!(
        recorded.starts_with(&format!(
            "[127.0.0.1]:{} ssh-ed25519 ",
            server.config.ssh.port
        )),
        "{recorded}"
    );

    let (result, screen) = server.login(&[PASSWORD]).await;
    assert!(result.is_ok());
    assert!(!screen.contains("Warning"), "{screen}");
    assert_eq!(server.known_hosts(), recorded);

    let other = key(9).public_key().to_openssh().expect("encodes");
    std::fs::write(
        server.folder.join("ssh/known_hosts"),
        format!("[127.0.0.1]:{} {other}\n", server.config.ssh.port),
    )
    .expect("replace the record");
    let (result, screen) = server.login(&[PASSWORD]).await;
    let error = result.err().expect("refused").to_string();
    for line in [
        "@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @",
        "Offending ED25519 key in ",
        "Host key verification failed.",
    ] {
        assert!(error.contains(line), "{error}");
    }
    assert_eq!(screen, "");
}

#[tokio::test]
async fn a_named_known_hosts_file_refuses_other_hosts_and_dev_null_accepts_all() {
    let mut server = Fixture::password(Rules::default()).await;
    server.config.ssh.known_hosts = Some(
        server
            .folder
            .join("ssh/known_hosts")
            .to_string_lossy()
            .into_owned(),
    );
    std::fs::create_dir(server.folder.join("ssh")).expect("folder");
    std::fs::write(server.folder.join("ssh/known_hosts"), "").expect("empty file");
    let (result, screen) = server.login(&[PASSWORD]).await;
    assert!(matches!(
        result,
        Err(BackendError::Ssh(SshBackendError::HostKeyUnknown { .. }))
    ));
    assert_eq!(screen, "");
    server.config.ssh.known_hosts = Some("/dev/null".into());
    let (result, screen) = server.login(&[PASSWORD]).await;
    assert!(result.is_ok());
    assert_eq!(screen, "alice@127.0.0.1's password: <hidden>\r\n");
}

#[tokio::test]
async fn a_host_key_that_cannot_be_saved_still_connects_with_a_warning() {
    let mut server = Fixture::password(Rules::default()).await;
    // A file where the folder should be.
    std::fs::write(server.folder.join("blocked"), "").expect("file");
    let path = server.folder.join("blocked/known_hosts");
    server.configure(&format!("UserKnownHostsFile {}\n", path.display()));
    let (result, screen) = server.login(&[PASSWORD]).await;
    assert!(result.is_ok(), "{:?}", result.err());
    assert!(
        screen.starts_with("Warning: Couldn't save the host key of '[127.0.0.1]:"),
        "{screen}"
    );
}

/// Everything the terminal shows, until `end`.
async fn shown(terminal: &mut Spawned, end: &str) -> String {
    let mut text = String::new();
    while !text.ends_with(end) {
        let output = timeout(Duration::from_secs(10), terminal.output.recv()).await;
        match output.expect("output in time") {
            Some(output) => text.push_str(&output),
            None => break,
        }
    }
    text
}

#[tokio::test]
async fn variables_and_the_remote_command_come_from_the_ssh_configuration() {
    let mut server = Fixture::password(Rules::default()).await;
    server.configure("SetEnv ROLE=ops\nRemoteCommand tmux attach\n");
    let (result, _) = server.login(&[PASSWORD]).await;
    let mut terminal = result.expect("signs in");
    assert_eq!(shown(&mut terminal, "attach").await, "ROLE=ops;tmux attach");
}

#[tokio::test]
async fn the_session_ends_with_the_message_ssh_prints() {
    let mut server = Fixture::password(Rules::default()).await;
    server.config.command = "exit".into();
    let (result, _) = server.login(&[PASSWORD]).await;
    let mut terminal = result.expect("signs in");
    let text = shown(&mut terminal, "closed.\r\n").await;
    assert_eq!(text, "Connection to 127.0.0.1 closed.\r\n");
    assert_eq!(terminal.exit.await.ok(), Some(0));
}

#[tokio::test]
async fn a_jump_host_is_signed_in_to_first() {
    let mut target = Fixture::password(Rules::default()).await;
    let jump = Fixture::password(Rules::default()).await;
    target.configure(&format!(
        "Match originalhost 127.0.0.1\n ProxyJump alice@localhost:{}\nMatch all\n",
        jump.config.ssh.port
    ));
    let (result, screen) = target.login(&[PASSWORD, PASSWORD]).await;
    let mut terminal = result.expect("signs in to both");
    let first = screen.find("alice@localhost's password: ");
    let second = screen.find("alice@127.0.0.1's password: ");
    assert!(first.is_some() && first < second, "{screen}");
    assert_eq!(shown(&mut terminal, "welcome").await, "welcome");
}

#[cfg(unix)]
#[tokio::test]
async fn a_proxy_command_carries_the_connection_and_its_errors_are_shown() {
    let mut server = Fixture::password(Rules::default()).await;
    server.configure("ProxyCommand sh -c 'echo no route to %h >&2; sleep 1'\n");
    let (result, screen) = server.login(&[PASSWORD]).await;
    assert!(result.is_err());
    assert_eq!(screen, "no route to 127.0.0.1\r\n");
    assert_eq!(server.connections.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn a_user_certificate_beside_the_key_signs_in() {
    let authority = key(50);
    let mut server = Fixture::new(
        "publickey",
        Rules {
            methods: vec![MethodKind::PublicKey],
            authority: Some(authority.public_key().clone()),
            ..Rules::default()
        },
    )
    .await;
    let path = server.encrypted_key(2, "open sesame");
    let mut builder = keys::ssh_key::certificate::Builder::new(
        [7; 16],
        key(2).public_key().key_data().clone(),
        1_000_000_000,
        4_000_000_000,
    )
    .expect("builder");
    builder.valid_principal("alice").expect("principal");
    let certificate = builder.sign(&authority).expect("signed");
    std::fs::write(
        format!("{}-cert.pub", path.display()),
        certificate.to_openssh().expect("encodes"),
    )
    .expect("certificate file");
    let (result, screen) = server.login(&["open sesame"]).await;
    assert!(result.is_ok(), "{:?}", result.err());
    assert_eq!(screen.matches("passphrase").count(), 1);
}

#[tokio::test]
async fn a_key_that_cannot_be_used_is_reported_and_the_password_asked_for() {
    let mut server = Fixture::new(
        "publickey,password",
        Rules {
            methods: vec![MethodKind::PublicKey, MethodKind::Password],
            ..Rules::default()
        },
    )
    .await;
    server.config.ssh.key = Some("/nonexistent/id".into());
    let (result, screen) = server.login(&[PASSWORD]).await;
    assert!(result.is_ok());
    assert!(
        screen.starts_with(
            "Warning: Identity file /nonexistent/id not accessible: No such file or directory.\r\n"
        ),
        "{screen}"
    );
}
