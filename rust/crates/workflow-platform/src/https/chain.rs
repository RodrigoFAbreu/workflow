//! Which servers are trusted. The measure is Python's `ssl.create_default_context`: this module is to
//! trust no server that it refuses. That was compared for many certificates and is not proven.
//!
//! OpenSSL builds one chain of certificates and then judges it; webpki tries every chain, and takes
//! from an authority of the store its name and key only. So the chain is chosen here, by OpenSSL's
//! rules (`X509_V_FLAG_TRUSTED_FIRST`, `X509_V_FLAG_PARTIAL_CHAIN`), and webpki gets the
//! certificates of that chain only. It goes from name to name, and no two authorities of the chain
//! may have the same name, so there is no other way for it than the chosen one. It verifies the
//! signatures, the server's name and the name constraints. [`judge`] checks each certificate in the
//! chain, the store's too, as `X509_V_FLAG_X509_STRICT` does.
//!
//! The code of this crate can only refuse. Every acceptance is webpki's own answer, for the chain that
//! it was given: signatures, dates, the server's name, constraints. No error of webpki is overruled,
//! and the signatures of the handshake are checked by rustls and webpki alone. So a mistake in the
//! checks here can never let through what webpki refuses. What only they check can still be missed by
//! such a mistake: that is what Python asks beyond webpki, such as the dates of an authority in the
//! store. The exception is the reading of the store (`trust.rs`): it decides which certificates
//! webpki is given as trusted.
//!
//! `docs/HTTPS.md` names the servers that Python trusts and this module does not.

use std::fmt;
use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    CertificateError, DigitallySignedStruct, Error, OtherError, RootCertStore, SignatureScheme,
};

use super::certificate::{
    Certificate, Period, CERTIFICATE_SIGNING, DIGITAL_SIGNATURE, KEY_AGREEMENT, KEY_ENCIPHERMENT,
    NETSCAPE_AUTHORITY, NETSCAPE_SERVER, REVOCATION_SIGNING,
};
use super::error::TlsProblem;
use super::trust::Store;

/// Why a chain is not trusted, when it is not webpki that says so.
#[derive(Debug, Clone, Copy)]
pub(super) struct Refusal {
    pub problem: TlsProblem,
    pub detail: &'static str,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.detail)
    }
}

impl std::error::Error for Refusal {}

impl From<Refusal> for Error {
    fn from(refusal: Refusal) -> Error {
        CertificateError::Other(OtherError(Arc::new(refusal))).into()
    }
}

/// The store has something for a name of the chain that OpenSSL may read and this crate does not.
const DOUBT: Refusal = Refusal {
    problem: TlsProblem::UnknownIssuer,
    detail: "the certificate store cannot be read where the server's authority would be",
};

/// Checks the certificates of servers against a [`Store`], at the time of the handshake.
#[derive(Debug)]
pub(super) struct Verifier {
    pub store: Arc<Store>,
    pub provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let read = |der| Certificate::read(der).ok_or(CertificateError::BadEncoding);
        let server = read(end_entity.as_ref())?;
        let sent = intermediates.iter().map(|der| read(der.as_ref()));
        let seconds = i64::try_from(now.as_secs()).unwrap_or(i64::MAX);
        let (chain, anchors) = choose(
            &self.store,
            server,
            sent.collect::<Result<_, _>>()?,
            seconds,
        )
        .ok_or(DOUBT)?;
        let between: Vec<_> = chain[1..]
            .iter()
            .map(|cert| CertificateDer::from(cert.der))
            .collect();
        // One, but for several that differ only in what OpenSSL does not compare. It takes the
        // first in its own order; here all of them must do.
        let mut answer = Err(CertificateError::UnknownIssuer.into());
        for anchor in anchors {
            let mut whole: Vec<_> = chain.iter().collect();
            // A server's certificate that is itself in the store is its own anchor.
            if anchor.der != chain[0].der {
                whole.push(&anchor);
            }
            judge(&whole, server_name, seconds)?;
            let anchor = CertificateDer::from(anchor.der);
            let webpki = self.webpki(anchor)?;
            answer = Ok(webpki.verify_server_cert(
                end_entity,
                &between,
                server_name,
                ocsp_response,
                now,
            )?);
        }
        answer
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls12_signature(message, cert, dss, algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls13_signature(message, cert, dss, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        let algorithms = &self.provider.signature_verification_algorithms;
        algorithms.supported_schemes()
    }
}

impl Verifier {
    /// webpki's verifier, which trusts `anchor` and nothing else.
    fn webpki(&self, anchor: CertificateDer<'_>) -> Result<Arc<WebPkiServerVerifier>, Error> {
        let mut roots = RootCertStore::empty();
        roots
            .add(anchor)
            .map_err(|_| CertificateError::BadEncoding)?;
        WebPkiServerVerifier::builder_with_provider(roots.into(), Arc::clone(&self.provider))
            .build()
            .map_err(|_| CertificateError::UnknownIssuer.into())
    }
}

/// The certificates that `X509_verify_cert` chooses: the server's and the ones it sent, in their
/// order, and the authority of the store that ends the chain. An authority of the store goes before
/// one that was sent, and the first choice stands, even when another would have done. `None` if the
/// store cannot tell.
fn choose<'a>(
    store: &'a Store,
    server: Certificate<'a>,
    mut sent: Vec<Certificate<'a>>,
    now: i64,
) -> Option<(Vec<Certificate<'a>>, Vec<Certificate<'a>>)> {
    let mut chain = vec![server];
    loop {
        let last = chain.last()?;
        let mut trusted = store.named(&last.issuer)?;
        trusted.retain(|issuer| last.names(issuer));
        if last.is_self_signed() {
            // Only the very same certificate counts in the store.
            break;
        }
        if !trusted.is_empty() {
            return Some((chain, best(trusted, now)));
        }
        let named = sent.iter().enumerate();
        let named = named.filter(|(_, issuer)| last.names(issuer));
        let valid = named
            .clone()
            .find(|(_, cert)| cert.period(now) == Period::Now);
        let next = valid.or_else(|| named.max_by_key(|(_, cert)| cert.not_after));
        let Some((at, _)) = next else {
            break;
        };
        chain.push(sent.remove(at));
    }
    // No authority at all: the server's certificate can still be trusted for itself.
    chain.truncate(1);
    let own = store.named(&chain[0].subject)?.into_iter();
    let own = own.filter(|trusted| trusted.der == chain[0].der).collect();
    Some((chain, own))
}

/// Those that are valid now; if none is, the one that ended last.
fn best(mut trusted: Vec<Certificate>, now: i64) -> Vec<Certificate> {
    if trusted.iter().any(|cert| cert.period(now) == Period::Now) {
        trusted.retain(|cert| cert.period(now) == Period::Now);
        return trusted;
    }
    let latest = trusted.into_iter().max_by_key(|cert| cert.not_after);
    latest.into_iter().collect()
}

/// `check_extensions` of OpenSSL, for the purpose of a TLS server, and the dates. `chain` goes from
/// the server's certificate to the one of the store.
fn judge(chain: &[&Certificate], server_name: &ServerName, now: i64) -> Result<(), Refusal> {
    let refuse = |problem, detail| Err(Refusal { problem, detail });
    let bad = |detail| refuse(TlsProblem::BadCertificate, detail);
    if let ServerName::DnsName(host) = server_name {
        // OpenSSL lets no wildcard stand for such a name.
        let host = host.as_ref().as_bytes();
        let names = chain[0].alternatives.iter().flat_map(|names| &names.dns);
        if host.contains(&b'_') && !names.clone().any(|name| name.eq_ignore_ascii_case(host)) {
            return refuse(
                TlsProblem::WrongHostName,
                "the server's certificate is for another host name",
            );
        }
    }
    for (at, cert) in chain.iter().enumerate() {
        let of_server = at == 0;
        match (cert.period(now), of_server) {
            (Period::Now, _) => {}
            (Period::Early, true) => {
                return refuse(
                    TlsProblem::NotYetValid,
                    "the server's certificate is not valid yet",
                )
            }
            (Period::Early, false) => {
                return refuse(
                    TlsProblem::NotYetValid,
                    "the certificate of the server's authority is not valid yet",
                )
            }
            (Period::Over, true) => {
                return refuse(TlsProblem::Expired, "the server's certificate has expired")
            }
            (Period::Over, false) => {
                return refuse(
                    TlsProblem::Expired,
                    "the certificate of the server's authority has expired",
                )
            }
        }
        if cert.unreadable || cert.unknown_critical || !cert.algorithms_agree {
            return bad("a certificate has a part that is not understood");
        }
        if cert.for_servers == Some(false) || !(if of_server { serves(cert) } else { signs(cert) })
        {
            return bad(if of_server {
                "the server's certificate is not one for a TLS server"
            } else {
                "the server's certificate is signed by one that is no authority for TLS servers"
            });
        }
        // The rules for certificates that an authority issued.
        let last = at + 1 == chain.len();
        if chain.len() > 1 && !(well_formed(cert) && (last || cert.names_issuers_key())) {
            return bad("a certificate does not follow the rules of RFC 5280");
        }
        let length = cert.basic_constraints.and_then(|basic| basic.path_length);
        if length.is_some_and(|length| at.saturating_sub(1) > length) {
            return bad("there are more authorities than one of them allows");
        }
        let above = &chain[at + 1..];
        if !of_server && above.iter().any(|other| other.subject == cert.subject) {
            return bad("two authorities of the server have the same name");
        }
        // OpenSSL also holds names in the subject to the constraints, which webpki does not.
        let names = cert.alternatives.as_ref();
        let mail = cert.subject.has_mail() || names.is_some_and(|names| names.other);
        let no_dns = of_server && names.is_none_or(|names| names.dns.is_empty());
        let limits = above.iter().map(|issuer| issuer.limits);
        if limits
            .into_iter()
            .any(|limits| limits.mail && mail || limits.dns && no_dns)
        {
            return bad("a certificate has a name that its authority may not give");
        }
    }
    Ok(())
}

/// Whether the key usage has one of `wanted`. A certificate without a key usage allows all.
fn allows(cert: &Certificate, wanted: u8) -> bool {
    cert.key_usage.is_none_or(|usage| usage & wanted != 0)
}

/// What a server's certificate may be. webpki refuses one that is an authority's.
fn serves(cert: &Certificate) -> bool {
    // Without basic constraints OpenSSL takes these as the signs of an authority.
    let netscape = cert.netscape.unwrap_or(NETSCAPE_SERVER);
    let signs = match cert.key_usage {
        Some(usage) => usage & CERTIFICATE_SIGNING != 0,
        None => netscape & NETSCAPE_AUTHORITY != 0,
    };
    allows(cert, DIGITAL_SIGNATURE | KEY_ENCIPHERMENT | KEY_AGREEMENT)
        && netscape & NETSCAPE_SERVER != 0
        && (cert.basic_constraints.is_some() || !signs)
}

/// What the certificate of an authority must be.
fn signs(cert: &Certificate) -> bool {
    cert.is_authority() && cert.key_usage.is_some() && allows(cert, CERTIFICATE_SIGNING)
}

fn well_formed(cert: &Certificate) -> bool {
    let authority = cert.is_authority();
    let names = cert.alternatives.as_ref();
    let named = !cert.subject.is_empty()
        || !authority
            && !allows(cert, REVOCATION_SIGNING)
            && names.is_some_and(|names| names.critical);
    let basic = match cert.basic_constraints {
        Some(basic) if authority => basic.critical && cert.key_id.is_some(),
        Some(basic) => basic.path_length.is_none(),
        None => true,
    };
    named
        && basic
        && !cert.issuer.is_empty()
        && (authority || cert.key_usage.is_none() || !allows(cert, CERTIFICATE_SIGNING))
        && (cert.version == 3 || !cert.has_extensions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::https::trust::TrustSettings;
    use rustls::pki_types::pem::PemObject;

    /// Without the checks of this module: what [`Verifier`] asks last refuses these by itself.
    #[test]
    fn webpki_alone_refuses_a_bad_certificate() {
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/tls");
        let read = |name: &str| CertificateDer::from_pem_file(folder.join(name)).unwrap();
        let env = [
            ("SSL_CERT_FILE".into(), folder.join("ca.pem").into()),
            ("SSL_CERT_DIR".into(), "".into()),
        ];
        let verifier = Verifier {
            store: Arc::new(TrustSettings::new(&env).load().unwrap()),
            provider: Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
        };
        let webpki = verifier.webpki(read("ca.pem")).unwrap();
        let host = ServerName::try_from("localhost").unwrap();
        let ask = |cert: &CertificateDer| {
            let alone = webpki.verify_server_cert(cert, &[], &host, &[], UnixTime::now());
            let whole = verifier.verify_server_cert(cert, &[], &host, &[], UnixTime::now());
            assert_eq!(alone.is_ok(), whole.is_ok());
            match alone {
                Ok(_) => None,
                Err(Error::InvalidCertificate(why)) => Some(why),
                Err(e) => panic!("{e}"),
            }
        };
        assert_eq!(ask(&read("server.pem")), None);
        let mut changed = read("server.pem").to_vec();
        *changed.last_mut().unwrap() ^= 1;
        assert_eq!(ask(&changed.into()), Some(CertificateError::BadSignature));
        let expired = ask(&read("expired.pem"));
        assert!(
            matches!(expired, Some(CertificateError::ExpiredContext { .. })),
            "{expired:?}"
        );
        let name = ask(&read("wrong-name.pem"));
        assert!(
            matches!(name, Some(CertificateError::NotValidForNameContext { .. })),
            "{name:?}"
        );
        let other = verifier.webpki(read("unknown-ca.pem")).unwrap();
        let unknown =
            other.verify_server_cert(&read("server.pem"), &[], &host, &[], UnixTime::now());
        assert_eq!(unknown.unwrap_err(), CertificateError::UnknownIssuer.into());
    }
}
