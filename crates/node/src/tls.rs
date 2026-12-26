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
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};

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

/// What is trusted by default, and the settings made from it so far.
#[derive(Default)]
struct Defaults {
    /// Set by `tls.setDefaultCACertificates`.
    roots: Option<Vec<CertificateDer<'static>>>,
    /// `--use-system-ca`
    system: bool,
    client: Option<Arc<ClientConfig>>,
    verifier: Option<Verified>,
}
/// Nothing where no authority is trusted at all, which rustls takes for a mistake.
type Verified = Option<Arc<WebPkiServerVerifier>>;

fn defaults() -> MutexGuard<'static, Defaults> {
    static D: LazyLock<Mutex<Defaults>> = LazyLock::new(Mutex::default);
    D.lock().unwrap_or_else(PoisonError::into_inner)
}
/// Trusts these from now on, in place of the built-in ones.
pub fn set_default_roots(pem: &[u8]) -> io::Result<()> {
    let roots = if pem.is_empty() { Vec::new() } else { certs(pem)? };
    let mut d = defaults();
    *d = Defaults { roots: Some(roots), system: d.system, ..Defaults::default() };
    Ok(())
}
/// Trusts the certificates of the system too.
pub fn use_system_roots() {
    defaults().system = true;
}
/// The certificates that the system trusts. None where they are not kept in a file.
pub fn system_roots() -> Vec<CertificateDer<'static>> {
    const FILES: [&str; 4] = ["/etc/ssl/certs/ca-certificates.crt", "/etc/pki/tls/certs/ca-bundle.crt", "/etc/ssl/ca-bundle.pem", "/etc/ssl/cert.pem"];
    let own = std::env::var_os("SSL_CERT_FILE");
    let files = own.iter().map(Path::new).chain(FILES.iter().map(Path::new));
    files.filter_map(|f| certs(&std::fs::read(f).ok()?).ok()).next().unwrap_or_default()
}
impl Defaults {
    fn roots(&self) -> io::Result<RootCertStore> {
        let mut store = RootCertStore::empty();
        if let Some(own) = &self.roots {
            store.add_parsable_certificates(own.iter().cloned());
            return Ok(store);
        }
        store.add_parsable_certificates(webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().cloned());
        if self.system || std::env::var_os("NODE_USE_SYSTEM_CA").is_some_and(|v| v == "1") {
            store.add_parsable_certificates(system_roots());
        }
        // The same escape hatch Node has for private certificate authorities.
        if let Some(f) = std::env::var_os("NODE_EXTRA_CA_CERTS") {
            store.add_parsable_certificates(certs(&std::fs::read(f)?)?);
        }
        Ok(store)
    }
}
fn verifier(roots: RootCertStore) -> io::Result<Verified> {
    if roots.is_empty() {
        return Ok(None);
    }
    WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider()).build().map(Some).map_err(invalid)
}
fn certs(pem: &[u8]) -> io::Result<Vec<CertificateDer<'static>>> {
    let list: Result<Vec<_>, _> = CertificateDer::pem_slice_iter(pem).collect();
    list.map_err(invalid).and_then(|l| if l.is_empty() { Err(invalid("no certificate in PEM data")) } else { Ok(l) })
}

/// Settings of `fetch` and WebSocket: the built-in roots, no client certificate.
pub fn default_client() -> io::Result<Arc<ClientConfig>> {
    let mut d = defaults();
    if let Some(c) = &d.client {
        return Ok(c.clone());
    }
    let b = ClientConfig::builder_with_provider(provider()).with_safe_default_protocol_versions().map_err(invalid)?;
    let c = Arc::new(b.with_root_certificates(d.roots()?).with_no_client_auth());
    Ok(d.client.insert(c).clone())
}
/// Node's (that is, OpenSSL's) names for what can be wrong with a certificate.
pub fn code(e: &rustls::Error) -> &'static str {
    use rustls::CertificateError as C;
    match e {
        rustls::Error::InvalidCertificate(c) => match c {
            C::Expired | C::ExpiredContext { .. } => "CERT_HAS_EXPIRED",
            C::NotValidYet | C::NotValidYetContext { .. } => "CERT_NOT_YET_VALID",
            C::NotValidForName | C::NotValidForNameContext { .. } => "ERR_TLS_CERT_ALTNAME_INVALID",
            C::UnknownIssuer => "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
            C::InvalidPurpose | C::InvalidPurposeContext { .. } => "INVALID_PURPOSE",
            _ => "CERT_REJECTED",
        },
        rustls::Error::AlertReceived(_) => "ERR_SSL_ALERT",
        _ => "EPROTO",
    }
}

fn versions(o: &Options) -> &[&'static SupportedProtocolVersion] {
    o.only.as_ref().map_or(rustls::ALL_VERSIONS, std::slice::from_ref)
}
pub fn client(o: &Options, name: &str) -> io::Result<(Arc<ClientConfig>, Check)> {
    let (verifier, trusted) = if let Some(ca) = &o.ca {
        let trusted = certs(ca)?;
        (verifier(store(&trusted)?)?, trusted)
    } else {
        let mut d = defaults();
        let v = match &d.verifier {
            Some(v) => v.clone(),
            None => verifier(d.roots()?)?,
        };
        (d.verifier.insert(v).clone(), d.roots.clone().unwrap_or_default())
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
        let roots = if o.ca.is_some() { store(&trusted)? } else { defaults().roots()? };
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
    Server(Verified, ServerName<'static>),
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
            Verifier::Server(None, _) => return Err(C::UnknownIssuer.into()),
            Verifier::Server(Some(v), name) => v.verify_server_cert(cert, rest, name, &[], UnixTime::now()).map(drop),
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
        let more = first.saturating_sub(128);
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
