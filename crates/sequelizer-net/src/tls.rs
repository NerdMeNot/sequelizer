//! TLS over rustls: the files a person chose for it, and how strictly the
//! server's certificate is checked.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, aws_lc_rs, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{
    CertificateDer, PrivateKeyDer, ServerName, SubjectPublicKeyInfoDer, UnixTime,
};
use rustls::{
    ClientConnection, DigitallySignedStruct, RootCertStore, SignatureScheme, SupportedCipherSuite,
};
use rustls_platform_verifier::BuilderVerifierExt;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use crate::dial::Wire;

/// Files the person chose for TLS, read once and copied into Sequelizer:
/// the server's CA certificate, and a client certificate with its key.
/// PEM text; cheap to clone.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct TlsFiles {
    /// Trusted instead of the system's roots when set (libpq's
    /// `sslrootcert`).
    pub ca: Option<Arc<[u8]>>,
    /// The client's certificate chain and private key (`sslcert`,
    /// `sslkey`).
    pub client: Option<ClientCert>,
}

/// A client certificate chain and its private key, PEM text.
#[derive(Clone, PartialEq, Eq)]
pub struct ClientCert {
    pub cert: Arc<[u8]>,
    pub key: Arc<[u8]>,
}

impl fmt::Debug for ClientCert {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The key is a secret: never print it.
        f.debug_struct("ClientCert").finish_non_exhaustive()
    }
}

impl fmt::Debug for TlsFiles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The key is a secret: never print any of it.
        f.debug_struct("TlsFiles")
            .field("ca", &self.ca.is_some())
            .field("client", &self.client.is_some())
            .finish()
    }
}

impl TlsFiles {
    /// The certificates in a CA file, or why it isn't one.
    pub fn read_ca(pem: &[u8]) -> Result<Vec<CertificateDer<'static>>, rustls::Error> {
        let certs = CertificateDer::pem_slice_iter(pem)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| rustls::Error::General(format!("the CA file: {error}")))?;
        if certs.is_empty() {
            return Err(rustls::Error::General(
                "the CA file holds no certificate".into(),
            ));
        }
        // Each must parse as a trust anchor, so a bad file is said when it
        // is chosen rather than when connecting. Copied: the certificates
        // are given back as well.
        let mut roots = RootCertStore::empty();
        for cert in &certs {
            roots
                .add(cert.clone())
                .map_err(|error| rustls::Error::General(format!("the CA file: {error}")))?;
        }
        Ok(certs)
    }

    /// A client certificate chain and its key, or why they aren't.
    pub fn read_client(
        cert: &[u8],
        key: &[u8],
    ) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>), rustls::Error> {
        let chain = CertificateDer::pem_slice_iter(cert)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| rustls::Error::General(format!("the client certificate: {error}")))?;
        if chain.is_empty() {
            return Err(rustls::Error::General(
                "the client certificate file holds no certificate".into(),
            ));
        }
        let key = PrivateKeyDer::from_pem_slice(key)
            .map_err(|error| rustls::Error::General(format!("the client key: {error}")))?;
        Ok((chain, key))
    }
}

/// How the connection is encrypted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tls {
    /// Plain TCP. Only sensible for a database on this Mac.
    Off,
    /// Encrypted, but the certificate is not checked (libpq's `require`).
    Require,
    /// Encrypted, and the certificate must be valid for the host name,
    /// checked against the macOS Keychain (libpq's `verify-full`).
    VerifyFull,
}

impl From<sequelizer_engine::TlsMode> for Tls {
    fn from(mode: sequelizer_engine::TlsMode) -> Self {
        match mode {
            sequelizer_engine::TlsMode::Off => Self::Off,
            sequelizer_engine::TlsMode::Require => Self::Require,
            sequelizer_engine::TlsMode::Verify => Self::VerifyFull,
        }
    }
}

/// How to agree on TLS, made once and used for every connection.
pub use rustls::ClientConfig;

/// `verify`: check the certificate (`verify-full`) against the chosen
/// CA file when there is one, else the Keychain; or accept any
/// certificate (`require`). A client certificate is sent when given.
pub fn config(verify: bool, files: Option<&TlsFiles>) -> Result<Arc<ClientConfig>, rustls::Error> {
    let provider = Arc::new(aws_lc_rs::default_provider());
    let builder = ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()?;
    let ca = files.and_then(|files| files.ca.as_deref());
    let client = files.and_then(|files| files.client.as_ref());
    let builder = match (verify, ca) {
        (true, Some(pem)) => {
            let mut roots = RootCertStore::empty();
            roots.add_parsable_certificates(TlsFiles::read_ca(pem)?);
            builder.with_root_certificates(roots)
        }
        (true, None) => builder.with_platform_verifier()?,
        (false, _) => builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AnyCertificate(provider))),
    };
    let config = match client {
        Some(client) => {
            let (chain, key) = TlsFiles::read_client(&client.cert, &client.key)?;
            builder.with_client_auth_cert(chain, key)?
        }
        None => builder.with_no_client_auth(),
    };
    Ok(Arc::new(config))
}

/// A finished handshake, for the connection test.
#[derive(Debug, Clone, Copy)]
pub struct Handshake {
    /// "TLSv1.3".
    pub version: Option<&'static str>,
    pub took: Duration,
}

impl Handshake {
    /// What `tls` agreed on, in the time since `started`.
    #[must_use]
    pub fn of(tls: &ClientConnection, started: Instant) -> Self {
        // As people write it: rustls's own names read "TLSv1_3".
        let version = match tls.protocol_version() {
            Some(rustls::ProtocolVersion::TLSv1_3) => Some("TLSv1.3"),
            Some(rustls::ProtocolVersion::TLSv1_2) => Some("TLSv1.2"),
            _ => None,
        };
        Self {
            version,
            took: started.elapsed(),
        }
    }
}

/// Agrees on TLS with `host` over `stream`.
pub async fn shake_hands(
    config: Arc<ClientConfig>,
    host: &str,
    stream: Box<dyn Wire>,
) -> std::io::Result<(TlsStream<Box<dyn Wire>>, Handshake)> {
    let started = Instant::now();
    let name = ServerName::try_from(host)
        .map_err(|error| std::io::Error::other(error.to_string()))?
        .to_owned(); // the handshake keeps it
    let tls = TlsConnector::from(config).connect(name, stream).await?;
    let done = Handshake::of(tls.get_ref().1, started);
    Ok((tls, done))
}

/// SHA-256, from the code TLS already brings.
#[must_use]
pub fn sha256(data: &[u8]) -> Option<Box<[u8]>> {
    let SupportedCipherSuite::Tls13(suite) = aws_lc_rs::cipher_suite::TLS13_AES_128_GCM_SHA256
    else {
        return None;
    };
    Some(suite.common.hash_provider.hash(data).as_ref().into())
}

/// A public key as servers send theirs (PEM, `BEGIN PUBLIC KEY`), in its
/// binary form.
#[must_use]
pub fn public_key(pem: &[u8]) -> Option<Box<[u8]>> {
    let key = SubjectPublicKeyInfoDer::from_pem_slice(pem).ok()?;
    Some(key.as_ref().into())
}

/// `Tls::Require`: accept any certificate, as libpq's `sslmode=require`
/// does, but still check the handshake is signed by that certificate.
#[derive(Debug)]
struct AnyCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{ClientCert, TlsFiles, config, sha256};

    // Made with openssl for these tests: a CA, and a client
    // certificate with its key. The key is a fixture, never a secret.
    const CA: &[u8] = include_bytes!("../tests/certs/ca.pem");
    const CLIENT: &[u8] = include_bytes!("../tests/certs/client.pem");
    const CLIENT_KEY: &[u8] = include_bytes!("../tests/certs/client.key");

    #[test]
    fn a_ca_file_and_a_client_certificate_make_a_connector() {
        assert_eq!(TlsFiles::read_ca(CA).unwrap().len(), 1);
        let files = TlsFiles {
            ca: Some(Arc::from(CA)),
            client: Some(ClientCert {
                cert: Arc::from(CLIENT),
                key: Arc::from(CLIENT_KEY),
            }),
        };
        config(true, Some(&files)).unwrap();
        config(false, Some(&files)).unwrap();
    }

    #[test]
    fn what_isnt_a_certificate_is_refused_before_connecting() {
        // Base64 that decodes, but isn't a certificate.
        let junk = b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
        assert!(TlsFiles::read_ca(junk).is_err());
        assert!(TlsFiles::read_ca(b"").is_err());
        assert!(TlsFiles::read_ca(CLIENT_KEY).is_err());
        // A certificate with no key, or a key that isn't one.
        assert!(TlsFiles::read_client(CLIENT, b"").is_err());
        assert!(TlsFiles::read_client(b"", CLIENT_KEY).is_err());
        // The key never shows in what is printed.
        let files = TlsFiles {
            ca: None,
            client: Some(ClientCert {
                cert: Arc::from(CLIENT),
                key: Arc::from(CLIENT_KEY),
            }),
        };
        assert!(!format!("{files:?}").contains("PRIVATE"));
    }

    #[test]
    fn a_text_is_hashed() {
        let hash = sha256(b"abc").unwrap();
        assert_eq!(hash.get(..4), Some([0xba, 0x78, 0x16, 0xbf].as_slice()));
        assert_eq!(hash.len(), 32);
    }
}
