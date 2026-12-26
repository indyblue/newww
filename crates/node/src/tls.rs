//! TLS settings shared by `fetch`, WebSocket and `tls` sockets.

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms, ring};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, ServerConfig, SignatureScheme};
use std::io;
use std::sync::{Arc, OnceLock};

/// Options of a TLS client.
#[derive(Default)]
pub struct ClientOptions {
    /// PEM certificates to trust instead of the built-in roots.
    pub ca: Option<Vec<u8>>,
    /// `rejectUnauthorized: false`
    pub insecure: bool,
    /// PEM certificate chain and key to present.
    pub identity: Option<(Vec<u8>, Vec<u8>)>,
    pub alpn: Vec<Vec<u8>>,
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

fn roots(ca: Option<&[u8]>) -> io::Result<RootCertStore> {
    let mut store = RootCertStore::empty();
    match ca {
        Some(pem) => {
            for c in certs(pem)? {
                store.add(c).map_err(invalid)?;
            }
        }
        None => {
            store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            // The same escape hatch Node has for private certificate authorities.
            if let Some(f) = std::env::var_os("NODE_EXTRA_CA_CERTS") {
                store.add_parsable_certificates(certs(&std::fs::read(f)?)?);
            }
        }
    }
    Ok(store)
}
fn certs(pem: &[u8]) -> io::Result<Vec<CertificateDer<'static>>> {
    let list: Result<Vec<_>, _> = CertificateDer::pem_slice_iter(pem).collect();
    list.map_err(invalid).and_then(|l| if l.is_empty() { Err(invalid("no certificate in PEM data")) } else { Ok(l) })
}
fn key(pem: &[u8]) -> io::Result<PrivateKeyDer<'static>> {
    PrivateKeyDer::from_pem_slice(pem).map_err(invalid)
}

/// Settings for ordinary clients: the built-in roots, no client certificate.
pub fn default_client() -> io::Result<Arc<ClientConfig>> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    if let Some(c) = CONFIG.get() {
        return Ok(c.clone());
    }
    let c = client(&ClientOptions::default())?;
    Ok(CONFIG.get_or_init(|| c).clone())
}

pub fn client(o: &ClientOptions) -> io::Result<Arc<ClientConfig>> {
    let b = ClientConfig::builder_with_provider(provider()).with_safe_default_protocol_versions().map_err(invalid)?;
    let b = if o.insecure {
        let algs = provider().signature_verification_algorithms;
        b.dangerous().with_custom_certificate_verifier(Arc::new(NoVerify(algs)))
    } else {
        b.with_root_certificates(roots(o.ca.as_deref())?)
    };
    let mut c = match &o.identity {
        Some((cert, k)) => b.with_client_auth_cert(certs(cert)?, key(k)?).map_err(invalid)?,
        None => b.with_no_client_auth(),
    };
    c.alpn_protocols = o.alpn.clone();
    Ok(Arc::new(c))
}

pub fn server(cert: &[u8], k: &[u8], alpn: Vec<Vec<u8>>) -> io::Result<Arc<ServerConfig>> {
    let b = ServerConfig::builder_with_provider(provider()).with_safe_default_protocol_versions().map_err(invalid)?;
    let mut c = b.with_no_client_auth().with_single_cert(certs(cert)?, key(k)?).map_err(invalid)?;
    c.alpn_protocols = alpn;
    Ok(Arc::new(c))
}

/// Name to verify and send as SNI. Brackets around IPv6 addresses are dropped.
pub fn server_name(host: &str) -> io::Result<ServerName<'static>> {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    ServerName::try_from(host.to_string()).map_err(invalid)
}

/// For `rejectUnauthorized: false`: accepts any certificate, but still checks that the server
/// holds its key.
#[derive(Debug)]
struct NoVerify(WebPkiSupportedAlgorithms);
impl ServerCertVerifier for NoVerify {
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
    fn verify_tls12_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(msg, cert, dss, &self.0)
    }
    fn verify_tls13_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(msg, cert, dss, &self.0)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_schemes()
    }
}
