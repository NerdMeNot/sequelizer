//! TLS for tokio-postgres over rustls, in our own few lines rather than a
//! crate, so it adds nothing to the build that rig and gpui do not already
//! compile.

use std::fmt;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, aws_lc_rs, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme, SupportedCipherSuite,
};
use rustls_platform_verifier::BuilderVerifierExt;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::oneshot;
use tokio_postgres::tls::{ChannelBinding, TlsConnect, TlsStream};
use tokio_rustls::TlsConnector;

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

/// Makes TLS connections to the server, checked or not.
#[derive(Debug, Clone)]
pub struct Connector {
    config: Arc<ClientConfig>,
}

impl Connector {
    /// `verify`: check the certificate (`verify-full`) against the chosen
    /// CA file when there is one, else the Keychain; or accept any
    /// certificate (`require`). A client certificate is sent when given.
    pub fn new(verify: bool, files: Option<&TlsFiles>) -> Result<Self, rustls::Error> {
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
        Ok(Self {
            config: Arc::new(config),
        })
    }

    /// A handshake with `host`, saying how it went on `report` once done.
    pub fn connect_to(
        &self,
        host: &str,
        report: Option<oneshot::Sender<Handshake>>,
    ) -> Result<Connect, rustls::pki_types::InvalidDnsNameError> {
        Ok(Connect {
            connector: TlsConnector::from(Arc::clone(&self.config)),
            // The handshake outlives `host`, so the name is owned.
            name: ServerName::try_from(host)?.to_owned(),
            report,
        })
    }
}

/// A finished handshake, for the connection test.
#[derive(Debug, Clone, Copy)]
pub struct Handshake {
    /// "TLSv1.3".
    pub version: Option<&'static str>,
    pub took: Duration,
}

pub struct Connect {
    connector: TlsConnector,
    name: ServerName<'static>,
    report: Option<oneshot::Sender<Handshake>>,
}

impl fmt::Debug for Connect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connect")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

// No `'static` on `S`: a `'static` bound in this impl leaves rustc unable to
// prove the connecting future `Send` (rust-lang/rust#64552), so the
// handshake is a named future, not a boxed one.
impl<S> TlsConnect<S> for Connect
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    type Stream = Stream<S>;
    type Error = io::Error;
    type Future = Handshaking<S>;

    fn connect(self, stream: S) -> Self::Future {
        Handshaking {
            inner: self.connector.connect(self.name, stream),
            started: Instant::now(),
            report: self.report,
        }
    }
}

/// The handshake in progress; reports how it went once it finishes.
pub struct Handshaking<S> {
    inner: tokio_rustls::client::Connect<S>,
    started: Instant,
    report: Option<oneshot::Sender<Handshake>>,
}

impl<S> fmt::Debug for Handshaking<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Handshaking").finish_non_exhaustive()
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Future for Handshaking<S> {
    type Output = io::Result<Stream<S>>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let tls = std::task::ready!(Pin::new(&mut this.inner).poll(cx))?;
        if let Some(report) = this.report.take() {
            // As people write it: rustls's own names read "TLSv1_3".
            let version = match tls.get_ref().1.protocol_version() {
                Some(rustls::ProtocolVersion::TLSv1_3) => Some("TLSv1.3"),
                Some(rustls::ProtocolVersion::TLSv1_2) => Some("TLSv1.2"),
                _ => None,
            };
            // Nobody listening is fine: only the test asks.
            report
                .send(Handshake {
                    version,
                    took: this.started.elapsed(),
                })
                .ok();
        }
        Poll::Ready(Ok(Stream(tls)))
    }
}

/// An encrypted socket.
#[derive(Debug)]
pub struct Stream<S>(tokio_rustls::client::TlsStream<S>);

impl<S: AsyncRead + AsyncWrite + Unpin> TlsStream for Stream<S> {
    /// SCRAM channel binding (`tls-server-end-point`, RFC 5929): the hash
    /// of the server's certificate, so a man in the middle holding another
    /// certificate can't relay the sign-in. With it the server is offered
    /// SCRAM-SHA-256-PLUS; without (a certificate this can't hash), plain
    /// SCRAM, as before.
    fn channel_binding(&self) -> ChannelBinding {
        self.0
            .get_ref()
            .1
            .peer_certificates()
            .and_then(<[_]>::first)
            .and_then(|leaf| end_point_hash(leaf.as_ref()))
            .map_or_else(ChannelBinding::none, ChannelBinding::tls_server_end_point)
    }
}

/// RFC 5929's `tls-server-end-point`: the certificate hashed with its
/// signature's hash, SHA-256 when that is MD5 or SHA-1. `None` for a
/// signature this can't name a hash for here (SHA-512, RSA-PSS, Ed25519).
fn end_point_hash(certificate: &[u8]) -> Option<Vec<u8>> {
    let hash = match signature_hash(signature_algorithm(certificate)?)? {
        Digest::Sha256 => &aws_lc_rs::cipher_suite::TLS13_AES_128_GCM_SHA256,
        Digest::Sha384 => &aws_lc_rs::cipher_suite::TLS13_AES_256_GCM_SHA384,
    };
    let SupportedCipherSuite::Tls13(suite) = hash else {
        return None;
    };
    Some(
        suite
            .common
            .hash_provider
            .hash(certificate)
            .as_ref()
            .to_vec(),
    )
}

#[derive(Debug, PartialEq, Eq)]
enum Digest {
    Sha256,
    Sha384,
}

/// The hash a signature algorithm (its OID's bytes) uses, as RFC 5929
/// picks it.
fn signature_hash(oid: &[u8]) -> Option<Digest> {
    // 1.2.840.113549.1.1.n: PKCS #1 RSA signatures.
    const RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01];
    // 1.2.840.10045.4: ECDSA signatures.
    const ECDSA: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04];
    match oid {
        // md5, sha1, sha256 with RSA.
        [rsa @ .., 0x04 | 0x05 | 0x0b] if rsa == RSA => Some(Digest::Sha256),
        [rsa @ .., 0x0c] if rsa == RSA => Some(Digest::Sha384),
        // ecdsa-with-SHA1, then ecdsa-with-SHA256.
        [ecdsa @ .., 0x01] if ecdsa == ECDSA => Some(Digest::Sha256),
        [ecdsa @ .., 0x03, 0x02] if ecdsa == ECDSA => Some(Digest::Sha256),
        [ecdsa @ .., 0x03, 0x03] if ecdsa == ECDSA => Some(Digest::Sha384),
        _ => None,
    }
}

/// The OID of a DER certificate's signatureAlgorithm: Certificate is a
/// SEQUENCE of tbsCertificate, signatureAlgorithm (a SEQUENCE starting
/// with the OID), signatureValue. A malformed certificate is `None`.
fn signature_algorithm(certificate: &[u8]) -> Option<&[u8]> {
    const SEQUENCE: u8 = 0x30;
    const OID: u8 = 0x06;
    let (SEQUENCE, body, _) = der(certificate)? else {
        return None;
    };
    let (SEQUENCE, _tbs, rest) = der(body)? else {
        return None;
    };
    let (SEQUENCE, algorithm, _) = der(rest)? else {
        return None;
    };
    let (OID, oid, _) = der(algorithm)? else {
        return None;
    };
    Some(oid)
}

/// One DER element: its tag, its contents, and what follows it.
fn der(bytes: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = bytes.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (length, rest) = if first < 0x80 {
        (usize::from(first), rest)
    } else {
        // Long form: the low bits say how many length bytes follow; a
        // certificate needs no more than four.
        let count = usize::from(first & 0x7f);
        if count == 0 || count > 4 {
            return None;
        }
        let (digits, rest) = rest.split_at_checked(count)?;
        let length = digits
            .iter()
            .fold(0usize, |length, &digit| (length << 8) | usize::from(digit));
        (length, rest)
    };
    let (contents, after) = rest.split_at_checked(length)?;
    Some((tag, contents, after))
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for Stream<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().0).poll_read(cx, buf)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for Stream<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().0).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().0).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().0).poll_shutdown(cx)
    }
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
    use std::fmt::Write as _;

    use super::{Digest, end_point_hash, signature_algorithm, signature_hash};

    // Self-signed certificates made with openssl; the hashes are its
    // `x509 -fingerprint` of each.
    const RSA_SHA256: &[u8] = include_bytes!("../tests/certs/rsa-sha256.der");
    const ECDSA_SHA384: &[u8] = include_bytes!("../tests/certs/ecdsa-sha384.der");
    const RSA_SHA512: &[u8] = include_bytes!("../tests/certs/rsa-sha512.der");

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().fold(String::new(), |mut text, b| {
            write!(text, "{b:02X}").unwrap();
            text
        })
    }

    #[test]
    fn the_certificate_is_hashed_with_its_signatures_hash() {
        assert_eq!(
            hex(&end_point_hash(RSA_SHA256).unwrap()),
            "D7DD5593F495BC555A268DDFDD5DD4392495486E818DE38CDBF6A254A8C1170D"
        );
        assert_eq!(
            hex(&end_point_hash(ECDSA_SHA384).unwrap()),
            "10608403C27BF74DCD61713F0D15422A7C3175298CB811BEFE2D6A59CC2BE9409D91F12E7A171FEA2FAE39E37E10EDF6"
        );
    }

    #[test]
    fn a_hash_this_cannot_make_means_no_binding() {
        assert_eq!(end_point_hash(RSA_SHA512), None);
        // Ed25519: 1.3.101.112.
        assert_eq!(signature_hash(&[0x2b, 0x65, 0x70]), None);
        // SHA-1 with RSA is hashed with SHA-256.
        assert_eq!(
            signature_hash(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x05]),
            Some(Digest::Sha256)
        );
    }

    #[test]
    fn a_malformed_certificate_is_none_not_a_panic() {
        for cut in 0..RSA_SHA256.len() {
            assert_eq!(
                end_point_hash(RSA_SHA256.get(..cut).unwrap()),
                None,
                "{cut}"
            );
        }
        assert_eq!(signature_algorithm(&[0x30, 0x85, 1, 2, 3, 4, 5]), None);
        assert_eq!(signature_algorithm(&[0x30, 0x80]), None);
        assert_eq!(signature_algorithm(&[]), None);
    }

    mod files {
        use std::sync::Arc;

        use super::super::{ClientCert, Connector, TlsFiles};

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
            Connector::new(true, Some(&files)).unwrap();
            Connector::new(false, Some(&files)).unwrap();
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
    }
}
