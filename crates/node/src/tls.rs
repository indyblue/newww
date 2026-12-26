//! TLS settings shared by `fetch`, WebSocket and `tls` sockets.
//!
//! `fetch` and WebSocket leave the checking of certificates to rustls. A `tls` socket has to report
//! what is wrong with one, or to let it pass (`rejectUnauthorized: false`), so its handshake takes
//! any certificate and `Check` judges it right after, before a byte of the program is sent.

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, ring};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::WebPkiClientVerifier;
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::sign::{CertifiedKey, SingleCertAndKey};
use rustls::{
    ClientConfig, DigitallySignedStruct, DistinguishedName, InconsistentKeys, RootCertStore, ServerConfig, SignatureScheme, SupportedProtocolVersion,
};
use std::io;
use std::sync::{Arc, OnceLock};

/// Options of a `tls` socket or server.
#[derive(Default)]
pub struct Options {
    /// PEM certificates to trust instead of the built-in roots.
    pub ca: Option<Vec<u8>>,
    /// PEM certificate chain and key to present.
    pub identity: Option<(Vec<u8>, Vec<u8>)>,
    pub alpn: Vec<Vec<u8>>,
    /// Ask clients for a certificate.
    pub request_cert: bool,
    /// Without TLS 1.2, without TLS 1.3.
    pub only: Option<&'static SupportedProtocolVersion>,
}

pub fn invalid(e: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}

// Deprecated for lacking post-quantum key exchange; the alternative, aws-lc, is a large C library.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    static P: OnceLock<Arc<CryptoProvider>> = OnceLock::new();
    P.get_or_init(|| Arc::new(ring::default_provider())).clone()
}

/// The certificate authorities trusted by default.
fn default_roots() -> io::Result<RootCertStore> {
    let mut store = RootCertStore::empty();
    store.add_parsable_certificates(webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().cloned());
    // The same escape hatch Node has for private certificate authorities.
    if let Some(f) = std::env::var_os("NODE_EXTRA_CA_CERTS") {
        store.add_parsable_certificates(certs(&std::fs::read(f)?)?);
    }
    Ok(store)
}
fn certs(pem: &[u8]) -> io::Result<Vec<CertificateDer<'static>>> {
    let list: Result<Vec<_>, _> = CertificateDer::pem_slice_iter(pem).collect();
    list.map_err(invalid).and_then(|l| if l.is_empty() { Err(invalid("no certificate in PEM data")) } else { Ok(l) })
}

/// Settings of `fetch` and WebSocket: the built-in roots, no client certificate.
pub fn default_client() -> io::Result<Arc<ClientConfig>> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    if let Some(c) = CONFIG.get() {
        return Ok(c.clone());
    }
    let b = ClientConfig::builder_with_provider(provider()).with_safe_default_protocol_versions().map_err(invalid)?;
    let c = Arc::new(b.with_root_certificates(default_roots()?).with_no_client_auth());
    Ok(CONFIG.get_or_init(|| c).clone())
}

fn versions(o: &Options) -> &[&'static SupportedProtocolVersion] {
    o.only.as_ref().map_or(rustls::ALL_VERSIONS, std::slice::from_ref)
}
pub fn client(o: &Options, name: &str) -> io::Result<(Arc<ClientConfig>, Check)> {
    static DEFAULT: OnceLock<Arc<WebPkiServerVerifier>> = OnceLock::new();
    let verifier = |roots| WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider()).build().map_err(invalid);
    let (verifier, trusted) = match (&o.ca, DEFAULT.get()) {
        (Some(ca), _) => {
            let trusted = certs(ca)?;
            (verifier(store(&trusted)?)?, trusted)
        }
        (None, Some(v)) => (v.clone(), Vec::new()),
        (None, None) => {
            let v = verifier(default_roots()?)?;
            (DEFAULT.get_or_init(|| v).clone(), Vec::new())
        }
    };
    let b = ClientConfig::builder_with_provider(provider()).with_protocol_versions(versions(o)).map_err(invalid)?;
    let b = b.dangerous().with_custom_certificate_verifier(Arc::new(AnyCertificate(Vec::new())));
    let mut c = match &o.identity {
        Some((cert, k)) => b.with_client_cert_resolver(identity(cert, k)?),
        None => b.with_no_client_auth(),
    };
    c.alpn_protocols.clone_from(&o.alpn);
    Ok((Arc::new(c), Check { by: Verifier::Server(verifier, server_name(name)?), trusted: trusted.into() }))
}

pub fn server(o: &Options) -> io::Result<(Arc<ServerConfig>, Option<Check>)> {
    let (cert, k) = o.identity.as_ref().ok_or_else(|| invalid("cert and key are required"))?;
    let b = ServerConfig::builder_with_provider(provider()).with_protocol_versions(versions(o)).map_err(invalid)?;
    let (b, check) = if o.request_cert {
        let trusted = o.ca.as_deref().map(certs).transpose()?.unwrap_or_default();
        let roots = if o.ca.is_some() { store(&trusted)? } else { default_roots()? };
        let v = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider()).build().map_err(invalid)?;
        let any = Arc::new(AnyCertificate(v.root_hint_subjects().to_vec()));
        (b.with_client_cert_verifier(any), Some(Check { by: Verifier::Client(v), trusted: trusted.into() }))
    } else {
        (b.with_no_client_auth(), None)
    };
    let mut c = b.with_cert_resolver(identity(cert, k)?);
    c.alpn_protocols.clone_from(&o.alpn);
    Ok((Arc::new(c), check))
}
/// A certificate to present, with its key.
fn identity(cert: &[u8], key: &[u8]) -> io::Result<Arc<SingleCertAndKey>> {
    let key = PrivateKeyDer::from_pem_slice(key).map_err(invalid)?;
    let key = provider().key_provider.load_private_key(key).map_err(invalid)?;
    let c = CertifiedKey::new(certs(cert)?, key);
    match c.keys_match() {
        Err(e)
            if !matches!(e, rustls::Error::InconsistentKeys(InconsistentKeys::Unknown)) && !refused(&e, &[webpki::Error::UnsupportedCertVersion]) =>
        {
            Err(invalid(e))
        }
        _ => Ok(Arc::new(c.into())),
    }
}
fn store(trusted: &[CertificateDer<'static>]) -> io::Result<RootCertStore> {
    let mut store = RootCertStore::empty();
    for c in trusted {
        store.add(c.clone()).map_err(invalid)?;
    }
    Ok(store)
}

/// Name to verify and send as SNI. Brackets around IPv6 addresses are dropped.
pub fn server_name(host: &str) -> io::Result<ServerName<'static>> {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    ServerName::try_from(host.to_string()).map_err(invalid)
}

/// How to judge the certificate of the other side.
#[derive(Clone)]
pub struct Check {
    by: Verifier,
    trusted: Arc<[CertificateDer<'static>]>,
}
#[derive(Clone)]
enum Verifier {
    Server(Arc<WebPkiServerVerifier>, ServerName<'static>),
    Client(Arc<dyn ClientCertVerifier>),
}
impl Check {
    /// Whether the chain leads to a trusted authority. The name of the server is left to `tls.checkServerIdentity`.
    pub fn run(&self, chain: &[CertificateDer<'_>]) -> Result<(), rustls::Error> {
        use rustls::CertificateError as C;
        let Some((cert, rest)) = chain.split_first() else {
            return Err(C::UnknownIssuer.into());
        };
        let r = match &self.by {
            Verifier::Server(v, name) => v.verify_server_cert(cert, rest, name, &[], UnixTime::now()).map(drop),
            Verifier::Client(v) => v.verify_client_cert(cert, rest, UnixTime::now()).map(drop),
        };
        match r {
            Err(rustls::Error::InvalidCertificate(C::NotValidForName | C::NotValidForNameContext { .. })) => Ok(()),
            // A self-signed certificate that is trusted itself, as is usual in development. Its dates are left to `tls.js`.
            Err(e) if self.trusted.contains(cert) && refused(&e, &[webpki::Error::CaUsedAsEndEntity, webpki::Error::UnsupportedCertVersion]) => {
                Ok(())
            }
            r => r,
        }
    }
}
/// Whether webpki refuses to deal with a certificate for one of these reasons.
fn refused(e: &rustls::Error, why: &[webpki::Error]) -> bool {
    match e {
        rustls::Error::InvalidCertificate(rustls::CertificateError::Other(e)) => e.0.downcast_ref().is_some_and(|e| why.contains(e)),
        _ => false,
    }
}

/// Checks a signature of the handshake. Certificates of version 1, which old devices have, are more
/// than webpki takes, so it gets only the key of those.
fn check_signature(
    r: Result<HandshakeSignatureValid, rustls::Error>,
    msg: &[u8],
    cert: &CertificateDer<'_>,
    dss: &DigitallySignedStruct,
) -> Result<HandshakeSignatureValid, rustls::Error> {
    if !r.as_ref().is_err_and(|e| refused(e, &[webpki::Error::UnsupportedCertVersion])) {
        return r;
    }
    let spki = public_key(cert).ok_or(rustls::CertificateError::BadEncoding)?.into();
    let key = webpki::RawPublicKeyEntity::try_from(&spki).map_err(|_| rustls::CertificateError::BadEncoding)?;
    let algorithms = provider().signature_verification_algorithms.mapping.iter().find(|(s, _)| *s == dss.scheme).map_or(&[][..], |(_, a)| a);
    if algorithms.iter().any(|a| key.verify_signature(*a, msg, dss.signature()).is_ok()) {
        Ok(HandshakeSignatureValid::assertion())
    } else {
        Err(rustls::CertificateError::BadSignature.into())
    }
}
/// The key in a certificate of version 1: after serial number, algorithm, issuer, dates and subject.
fn public_key(cert: &[u8]) -> Option<&[u8]> {
    /// An element's contents, and where it ends.
    fn element(b: &[u8]) -> Option<(&[u8], usize)> {
        let first = usize::from(*b.get(1)?);
        let more = if first < 128 { 0 } else { first - 128 };
        let size =
            if more == 0 { first } else { b.get(2..2 + more)?.iter().try_fold(0usize, |n, x| n.checked_mul(256)?.checked_add((*x).into()))? };
        let end = size.checked_add(2 + more)?;
        Some((b.get(2 + more..end)?, end))
    }
    let mut b = element(element(cert)?.0)?.0;
    for _ in 0..5 {
        b = &b[element(b)?.1..];
    }
    b.get(..element(b)?.1)
}

/// Accepts any certificate, but still checks that the other side holds its key.
/// With the names of the authorities a server asks for.
#[derive(Debug)]
struct AnyCertificate(Vec<DistinguishedName>);
/// The part that is the same for both sides.
macro_rules! signatures {
    () => {
        fn verify_tls12_signature(
            &self,
            msg: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            check_signature(rustls::crypto::verify_tls12_signature(msg, cert, dss, &provider().signature_verification_algorithms), msg, cert, dss)
        }
        fn verify_tls13_signature(
            &self,
            msg: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            check_signature(rustls::crypto::verify_tls13_signature(msg, cert, dss, &provider().signature_verification_algorithms), msg, cert, dss)
        }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            provider().signature_verification_algorithms.supported_schemes()
        }
    };
}
impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    signatures!();
}
impl ClientCertVerifier for AnyCertificate {
    fn client_auth_mandatory(&self) -> bool {
        false
    }
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &self.0
    }
    fn verify_client_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: UnixTime) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }
    signatures!();
}
