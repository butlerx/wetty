//! An SSH server running in the test.

use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::{self, PrivateKey, PublicKey};
use russh::server::{self, Auth, Msg, Session};
use russh::{Channel, ChannelId, MethodKind, MethodSet};
use tokio::net::TcpListener;

pub const PASSWORD: &str = "correct horse";
pub const CODE: &str = "123456";

/// What the server lets in.
#[derive(Clone, Default)]
pub struct Rules {
    pub methods: Vec<MethodKind>,
    /// Ask for a code after a correct password.
    pub second_factor: bool,
    pub key: Option<PublicKey>,
    pub banner: Option<String>,
    /// Accept certificates signed by this key.
    pub authority: Option<PublicKey>,
}

#[derive(Clone)]
struct Account {
    rules: Rules,
    password_ok: bool,
    /// The columns and rows the terminal was asked for with.
    size: (u32, u32),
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
        columns: u32,
        rows: u32,
        _width: u32,
        _height: u32,
        _modes: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.size = (columns, rows);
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

    /// `exit` ends as a shell does, and `size` prints the terminal's; anything else is repeated back.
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
        } else if command == b"size" {
            let (columns, rows) = self.size;
            session.data(channel, format!("{columns}x{rows}"))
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

/// The key made from `seed`; the server's own is `key(1)`.
pub fn key(seed: u8) -> PrivateKey {
    PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]))
}

/// Serves everyone who connects, counting them.
pub async fn listen(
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
            size: (0, 0),
        };
        let config = Arc::clone(&config);
        tokio::spawn(async move {
            if let Ok(session) = server::run_stream(config, stream, account).await {
                let _ = session.await;
            }
        });
    }
}
