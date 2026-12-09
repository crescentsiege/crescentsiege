use std::fmt;
use std::sync::Arc;

use base64::Engine;
use cs_platform::crash::PanicsHandled;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{WebPkiSupportedAlgorithms, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::ParsedCertificate;
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore, ServerConfig, SignatureScheme,
};

use tokio::sync::OnceCell;

/// Server identity configured from DER certificates (leaf first) and its DER private key.
#[derive(Clone)]
pub struct ServerTls(pub(crate) ServerMode);

#[derive(Clone)]
pub(crate) enum ServerMode {
    Tls(Arc<ServerConfig>),
    #[cfg(feature = "dev-plaintext")]
    Plaintext,
}

impl std::fmt::Debug for ServerTls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            ServerMode::Tls(_) => f.write_str("ServerTls(Tls)"),
            #[cfg(feature = "dev-plaintext")]
            ServerMode::Plaintext => f.write_str("ServerTls(Plaintext)"),
        }
    }
}

impl ServerTls {
    /// Build a TLS 1.3 server with the ring provider.
    pub fn from_der(
        chain: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
    ) -> Result<Self, rustls::Error> {
        let config = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_no_client_auth()
            .with_single_cert(chain, key)?;
        Ok(Self(ServerMode::Tls(Arc::new(config))))
    }

    /// Disable TLS for loopback-only development.
    #[cfg(feature = "dev-plaintext")]
    pub const fn dev_plaintext() -> Self {
        Self(ServerMode::Plaintext)
    }
}

/// Server verification policy for a client connection.
#[derive(Clone, Debug)]
pub struct ClientTls(Trust);

#[derive(Clone, Debug)]
enum Trust {
    TrustedRoots(Arc<OnceCell<Arc<RootCertStore>>>),
    Pins(Vec<[u8; 32]>),
    #[cfg(feature = "dev-plaintext")]
    Plaintext,
}

pub(crate) enum ClientMode {
    Tls(Arc<ClientConfig>, ServerName<'static>),
    #[cfg(feature = "dev-plaintext")]
    Plaintext,
}

impl Default for ClientTls {
    fn default() -> Self {
        Self::trusted_roots()
    }
}

impl ClientTls {
    /// Verify the certificate chain and host name with roots from the operating system.
    /// Successful root loads are shared by this policy and its clones.
    pub fn trusted_roots() -> Self {
        Self(Trust::TrustedRoots(Arc::new(OnceCell::new())))
    }

    /// Parse the realm's standard base64 SHA-256 hashes of the leaf certificate SPKI.
    /// An empty list selects platform root verification. A malformed entry fails closed.
    pub fn from_pins<I, S>(pins: I) -> Result<Self, InvalidPin>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut hashes = Vec::new();
        for (index, pin) in pins.into_iter().enumerate() {
            let mut hash = [0; 32];
            let size = base64::engine::general_purpose::STANDARD
                .decode_slice(pin.as_ref(), &mut hash)
                .map_err(|_| InvalidPin { index })?;
            if size != hash.len() {
                return Err(InvalidPin { index });
            }
            hashes.push(hash);
        }
        if hashes.is_empty() {
            Ok(Self::trusted_roots())
        } else {
            Ok(Self(Trust::Pins(hashes)))
        }
    }

    /// Disable TLS for loopback-only development.
    #[cfg(feature = "dev-plaintext")]
    pub const fn dev_plaintext() -> Self {
        Self(Trust::Plaintext)
    }

    pub(crate) async fn into_config(self, host: &str) -> Result<ClientMode, crate::ConnectError> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let builder = ClientConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])?;
        let builder = match self.0 {
            Trust::TrustedRoots(cache) => {
                builder.with_root_certificates(cached_roots(&cache, platform_roots).await?)
            }
            Trust::Pins(hashes) => {
                builder
                    .dangerous()
                    .with_custom_certificate_verifier(Arc::new(PinnedVerifier {
                        hashes,
                        algorithms: provider.signature_verification_algorithms,
                    }))
            }
            #[cfg(feature = "dev-plaintext")]
            Trust::Plaintext => return Ok(ClientMode::Plaintext),
        };
        let config = builder.with_no_client_auth();
        let server_name =
            ServerName::try_from(host.to_owned()).map_err(|_| crate::ConnectError::InvalidServerName)?;
        Ok(ClientMode::Tls(Arc::new(config), server_name))
    }
}

async fn cached_roots(
    cache: &OnceCell<Arc<RootCertStore>>,
    load: impl FnOnce() -> Result<RootCertStore, crate::ConnectError> + Send + 'static,
) -> Result<Arc<RootCertStore>, crate::ConnectError> {
    let roots = cache
        .get_or_try_init(|| async {
            // A panic while loading fails with `TrustStore`, handled (ENG-049).
            let roots = tokio::task::spawn_blocking(move || {
                let _handled = PanicsHandled::enter();
                load()
            })
            .await
            .map_err(|_| crate::ConnectError::TrustStore)??;
            Ok::<_, crate::ConnectError>(Arc::new(roots))
        })
        .await?;
    Ok(roots.clone())
}

fn platform_roots() -> Result<RootCertStore, crate::ConnectError> {
    let native = rustls_native_certs::load_native_certs();
    collect_roots(native.certs, native.errors)
}

fn collect_roots(
    certs: Vec<CertificateDer<'static>>,
    errors: impl IntoIterator<Item = impl fmt::Display>,
) -> Result<RootCertStore, crate::ConnectError> {
    for error in errors {
        tracing::warn!(reason = %error, "platform trust root load failed");
    }
    let mut roots = RootCertStore::empty();
    let (_, rejected) = roots.add_parsable_certificates(certs);
    if rejected != 0 {
        tracing::warn!(rejected, "platform trust root certificates could not be parsed");
    }
    if roots.is_empty() {
        return Err(crate::ConnectError::TrustStore);
    }
    Ok(roots)
}

/// The pin at the given zero-based index was not a base64-encoded SHA-256 hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid TLS pin at index {index}")]
pub struct InvalidPin {
    pub index: usize,
}

#[derive(Debug)]
struct PinnedVerifier {
    hashes: Vec<[u8; 32]>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let spki = ParsedCertificate::try_from(end_entity)?.subject_public_key_info();
        let digest = ring::digest::digest(&ring::digest::SHA256, spki.as_ref());
        if self.hashes.iter().any(|pin| pin.as_slice() == digest.as_ref()) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(CertificateError::ApplicationVerificationFailure.into())
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOffered,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, signature, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// Certificates, keys and TLS ends over in-memory pipes, for this crate's unit tests (TST-007):
/// the real rustls configurations of [`ServerTls`] and [`ClientTls`] on a [`tokio::io::duplex`].
#[cfg(test)]
pub(crate) mod test_support {
    use std::io;

    use base64::Engine as _;
    use rcgen::{CertifiedKey, KeyPair, PublicKeyData as _};
    use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
    use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, duplex};
    use tokio_rustls::{TlsAcceptor, TlsConnector, client, server};

    use super::{ClientMode, ClientTls, ServerMode, ServerTls};

    pub(crate) fn self_signed(host: &str) -> CertifiedKey<KeyPair> {
        rcgen::generate_simple_self_signed(vec![host.to_owned()]).unwrap()
    }

    pub(crate) fn server_tls(cert: &CertificateDer<'static>, key: &KeyPair) -> ServerTls {
        let key = PrivatePkcs8KeyDer::from(key.serialize_der());
        ServerTls::from_der(vec![cert.clone()], key.into()).unwrap()
    }

    /// The realm file's pin of `key`: base64 SHA-256 of its SubjectPublicKeyInfo (NET-002).
    pub(crate) fn pin(key: &KeyPair) -> String {
        let digest = ring::digest::digest(&ring::digest::SHA256, &key.subject_public_key_info());
        base64::engine::general_purpose::STANDARD.encode(digest.as_ref())
    }

    pub(crate) fn acceptor(tls: &ServerTls) -> TlsAcceptor {
        match &tls.0 {
            ServerMode::Tls(config) => TlsAcceptor::from(config.clone()),
            #[cfg(feature = "dev-plaintext")]
            ServerMode::Plaintext => panic!("a TLS server was expected"),
        }
    }

    /// The client's TLS handshake on `stream`, with the configuration `policy` makes for `host`.
    pub(crate) async fn connect<S>(
        stream: S,
        policy: ClientTls,
        host: &str,
    ) -> io::Result<client::TlsStream<S>>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        match policy.into_config(host).await.unwrap() {
            ClientMode::Tls(config, name) => TlsConnector::from(config).connect(name, stream).await,
            #[cfg(feature = "dev-plaintext")]
            ClientMode::Plaintext => panic!("a TLS client was expected"),
        }
    }

    /// Both ends of one handshake over an in-memory pipe.
    pub(crate) async fn handshake(
        server: &ServerTls,
        policy: ClientTls,
        host: &str,
    ) -> (
        io::Result<server::TlsStream<DuplexStream>>,
        io::Result<client::TlsStream<DuplexStream>>,
    ) {
        let (client_end, server_end) = duplex(64 * 1024);
        let acceptor = acceptor(server);
        // A client that refuses the server drops its end, which ends the server's handshake too.
        tokio::join!(acceptor.accept(server_end), connect(client_end, policy, host))
    }

    /// The rustls error inside a failed handshake.
    pub(crate) fn tls_error(error: &io::Error) -> Option<&rustls::Error> {
        error.get_ref()?.downcast_ref::<rustls::Error>()
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
    use rustls::ProtocolVersion;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::test_support::{acceptor, connect, handshake, pin, self_signed, server_tls, tls_error};

    const REALM_HOST: &str = "realm.test";

    fn certificate_error(error: &io::Error) -> CertificateError {
        match tls_error(error) {
            Some(rustls::Error::InvalidCertificate(certificate)) => certificate.clone(),
            other => panic!("expected a certificate error, got {other:?} from {error}"),
        }
    }

    /// The platform-roots policy, its roots already loaded: `roots` instead of the OS store.
    fn trusting(roots: &[&CertificateDer<'static>]) -> ClientTls {
        let mut store = RootCertStore::empty();
        for root in roots {
            store.add((*root).clone()).unwrap();
        }
        let policy = ClientTls::trusted_roots();
        let Trust::TrustedRoots(cache) = &policy.0 else {
            panic!("expected a platform root policy");
        };
        cache.set(Arc::new(store)).unwrap();
        policy
    }

    #[tokio::test]
    async fn net_001_connections_use_tls_1_3_and_refuse_unencrypted_frames() {
        let identity = self_signed(REALM_HOST);
        let server = server_tls(identity.cert.der(), &identity.signing_key);
        let policy = ClientTls::from_pins([pin(&identity.signing_key)]).unwrap();

        // The real server and client configurations agree on TLS 1.3 and carry bytes both ways.
        let (accepted, connected) = handshake(&server, policy, REALM_HOST).await;
        let (mut accepted, mut connected) = (accepted.unwrap(), connected.unwrap());
        assert_eq!(
            accepted.get_ref().1.protocol_version(),
            Some(ProtocolVersion::TLSv1_3)
        );
        assert_eq!(
            connected.get_ref().1.protocol_version(),
            Some(ProtocolVersion::TLSv1_3)
        );
        connected.write_all(b"frame").await.unwrap();
        connected.flush().await.unwrap();
        let mut bytes = [0; 5];
        accepted.read_exact(&mut bytes).await.unwrap();
        assert_eq!(&bytes, b"frame");

        // A peer that sends a protocol frame without TLS is refused at the handshake.
        let (mut client_end, server_end) = tokio::io::duplex(4096);
        let hello = cs_proto::ClientMessage::Hello(cs_proto::Hello {
            protocol: cs_proto::PROTOCOL_VERSION,
            client_build: "0.1.0".into(),
            platform: cs_proto::Platform::Linux,
            realm: "synthetic-test".into(),
            role: cs_proto::Role::Login,
            extensions: Vec::new(),
        });
        let frame = cs_proto::FrameWriter::new(cs_proto::Direction::ClientToServer, 4096)
            .write(hello.id(), &hello.encode(0).unwrap())
            .unwrap();
        client_end.write_all(&frame).await.unwrap();
        assert!(acceptor(&server).accept(server_end).await.is_err());

        // The client offers nothing but TLS 1.3 either: it refuses a peer that answers in plain bytes.
        let (client_end, mut server_end) = tokio::io::duplex(4096);
        let (answered, connected) = tokio::join!(
            async move {
                let mut hello = [0; 5];
                server_end.read_exact(&mut hello).await.unwrap();
                // A TLS record header: handshake, TLS 1.2 record version (RFC 8446 §5.1).
                assert_eq!(hello[..3], [22, 3, 1]);
                server_end.write_all(&frame).await
            },
            connect(
                client_end,
                ClientTls::from_pins([pin(&identity.signing_key)]).unwrap(),
                REALM_HOST
            )
        );
        answered.unwrap();
        assert!(connected.is_err());
    }

    #[tokio::test]
    async fn net_002_platform_roots_check_the_chain_and_the_realm_host_name() {
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params
            .distinguished_name
            .push(DnType::CommonName, "Synthetic test root");
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(ca_params, KeyPair::generate().unwrap()).unwrap();
        let leaf_key = KeyPair::generate().unwrap();
        let leaf = CertificateParams::new(vec![REALM_HOST.to_owned()])
            .unwrap()
            .signed_by(&leaf_key, &ca)
            .unwrap();
        let server = server_tls(leaf.der(), &leaf_key);

        // A chain to a trusted root, for the realm file's host name.
        let (accepted, connected) = handshake(&server, trusting(&[ca.der()]), REALM_HOST).await;
        accepted.unwrap();
        connected.unwrap();

        // The same certificate for another host name is refused.
        let (_, connected) = handshake(&server, trusting(&[ca.der()]), "other.test").await;
        assert!(matches!(
            certificate_error(&connected.unwrap_err()),
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. }
        ));

        // A self-signed certificate is not signed by any trusted root.
        let untrusted = self_signed(REALM_HOST);
        let server = server_tls(untrusted.cert.der(), &untrusted.signing_key);
        let (_, connected) = handshake(&server, trusting(&[ca.der()]), REALM_HOST).await;
        assert_eq!(
            certificate_error(&connected.unwrap_err()),
            CertificateError::UnknownIssuer
        );
    }

    #[tokio::test]
    async fn net_002_pins_accept_exactly_the_pinned_keys_instead_of_the_roots() {
        let pinned = self_signed(REALM_HOST);
        let other = self_signed(REALM_HOST);
        let server = server_tls(pinned.cert.der(), &pinned.signing_key);

        // A self-signed operator certificate is accepted by its pin, also among others.
        for pins in [
            vec![pin(&pinned.signing_key)],
            vec![pin(&other.signing_key), pin(&pinned.signing_key)],
        ] {
            let policy = ClientTls::from_pins(&pins).unwrap();
            let (accepted, connected) = handshake(&server, policy, REALM_HOST).await;
            accepted.unwrap();
            connected.unwrap();
        }

        // Pinned to a different key: refused, even when the platform roots would trust it.
        let policy = ClientTls::from_pins([pin(&other.signing_key)]).unwrap();
        let (_, connected) = handshake(&server, policy, REALM_HOST).await;
        assert_eq!(
            certificate_error(&connected.unwrap_err()),
            CertificateError::ApplicationVerificationFailure
        );

        // A malformed pin fails closed; no pins at all means the platform roots.
        assert_eq!(
            ClientTls::from_pins([pin(&pinned.signing_key).as_str(), "not-a-hash"]).unwrap_err(),
            InvalidPin { index: 1 }
        );
        let short = base64::engine::general_purpose::STANDARD.encode([0u8; 16]);
        assert_eq!(
            ClientTls::from_pins([short]).unwrap_err(),
            InvalidPin { index: 0 }
        );
        assert!(matches!(
            ClientTls::from_pins(Vec::<String>::new()).unwrap().0,
            Trust::TrustedRoots(_)
        ));
    }

    #[tokio::test]
    async fn native_roots_load_once_for_cloned_client_tls() {
        let policy = ClientTls::trusted_roots();
        let Trust::TrustedRoots(first) = policy.0.clone() else {
            panic!("expected a platform root policy");
        };
        let Trust::TrustedRoots(second) = policy.clone().0 else {
            panic!("expected a cloned platform root policy");
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let load = || {
            let calls = calls.clone();
            move || {
                calls.fetch_add(1, Ordering::Relaxed);
                Ok(RootCertStore::empty())
            }
        };
        let (one, two) = tokio::join!(cached_roots(&first, load()), cached_roots(&second, load()));
        assert!(Arc::ptr_eq(&one.unwrap(), &two.unwrap()));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl Write for Log {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn native_root_load_logs_partial_errors_and_retains_valid_roots() {
        // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
        if !crate::test_process::alone(concat!(
            module_path!(),
            "::native_root_load_logs_partial_errors_and_retains_valid_roots"
        )) {
            return;
        }
        let output = Log::default();
        let writer = output.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let cert = rcgen::generate_simple_self_signed(vec!["root.test".into()])
            .unwrap()
            .cert;
        let roots = tracing::subscriber::with_default(subscriber, || {
            collect_roots(
                vec![cert.der().clone(), CertificateDer::from(vec![0])],
                [io::Error::other("synthetic root read error")],
            )
        })
        .unwrap();
        assert_eq!(roots.len(), 1);
        let bytes = output.0.lock().unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(text.contains("platform trust root load failed"));
        assert!(text.contains("synthetic root read error"));
        assert!(text.contains("platform trust root certificates could not be parsed"));
    }
}
