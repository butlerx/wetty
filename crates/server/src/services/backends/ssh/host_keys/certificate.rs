//! Host certificates, signed by an authority instead of recorded one by one.

use std::time::{SystemTime, UNIX_EPOCH};

use russh::keys::ssh_key::certificate::CertType;
use russh::keys::{Certificate, HashAlg};

use super::{HostKeyCheck, SshBackendError, Trust};
use crate::services::backends::ssh::patterns;

impl HostKeyCheck {
    /// Checks a certificate from a trusted authority: that it is genuine, in
    /// date, for a host, and for this one.
    pub(super) fn verify_certificate(
        &self,
        certificate: &Certificate,
    ) -> Result<Trust, SshBackendError> {
        let refuse = |reason| SshBackendError::HostCertificateInvalid {
            host: self.host.clone(),
            reason,
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| refuse("the clock is wrong"))?
            .as_secs();
        // Finding the authority in known_hosts is what makes it trusted.
        let authority = certificate.signature_key().fingerprint(HashAlg::Sha256);
        certificate
            .validate_at(now, [&authority])
            .map_err(|_| refuse("its signature is wrong or it isn't valid now"))?;
        if certificate.cert_type() != CertType::Host {
            return Err(refuse("it isn't a host certificate"));
        }
        if certificate.critical_options().iter().next().is_some() {
            return Err(refuse("it has options that aren't supported"));
        }
        let name = self.alias.as_deref().unwrap_or(&self.host).to_lowercase();
        if !certificate
            .valid_principals()
            .iter()
            .any(|principal| patterns::matches(&principal.to_lowercase(), &name))
        {
            return Err(refuse("it is for another host"));
        }
        Ok(Trust::Certified)
    }
}

#[cfg(test)]
mod tests {
    use russh::keys::PublicKeyOrCertificate;

    use super::super::testing::{certificate, check};
    use super::*;
    use crate::services::backends::BackendError;

    #[tokio::test]
    async fn a_certificate_is_trusted_only_from_an_authority_for_this_host_in_date() {
        for (kind, principal, days, trusted) in [
            (CertType::Host, "web1.example.com", 20, true),
            (CertType::Host, "web*.example.com", 20, true),
            (CertType::Host, "web2.example.com", 20, false),
            (CertType::Host, "web1.example.com", 5, false),
            (CertType::User, "web1.example.com", 20, false),
        ] {
            let (certificate, line) = certificate(kind, principal, days);
            let (check, _file) = check(&line, 22);
            let presented = PublicKeyOrCertificate::Certificate(certificate);
            let result = check.check(&presented).await;
            if trusted {
                assert_eq!(result.expect("trusted"), Trust::Certified);
            } else {
                assert!(matches!(
                    result,
                    Err(BackendError::Ssh(
                        SshBackendError::HostCertificateInvalid { .. }
                    ))
                ));
            }
        }
    }
}
