//! Our side of a connection while the server proves who it is.

use russh::client;
use russh::keys::PublicKeyOrCertificate;

use super::{BackendError, HostKeyCheck, Trust, type_name};
use crate::services::backends::ssh::notices::Notices;

/// Our side of an SSH connection: checks the server's key and collects what it
/// wants the visitor to read. The key may not change while connected.
pub(crate) struct ServerHandler {
    check: HostKeyCheck,
    notices: Notices,
}

impl ServerHandler {
    pub(crate) fn new(check: HostKeyCheck, notices: Notices) -> Self {
        Self { check, notices }
    }
}

impl client::Handler for ServerHandler {
    type Error = BackendError;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let trust = self.check.check(key).await?;
        let algorithm = match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.algorithm(),
            PublicKeyOrCertificate::Certificate(certificate) => certificate.algorithm(),
        };
        let host = self.check.recorded_name();
        match trust {
            Trust::Recorded | Trust::Certified | Trust::Unchecked => {}
            Trust::Remembered => self.notices.add(&format!(
                "Warning: Permanently added '{host}' ({}) to the list of known hosts.\n",
                type_name(&algorithm)
            )),
            Trust::NotSaved(path) => self.notices.add(&format!(
                "Warning: Couldn't save the host key of '{host}' to {}.\n",
                path.display()
            )),
        }
        Ok(true)
    }

    fn auth_banner(
        &mut self,
        banner: &str,
        _session: &mut client::Session,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send {
        self.notices.add(banner);
        std::future::ready(Ok(()))
    }
}
