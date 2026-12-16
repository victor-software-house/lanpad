use std::collections::BTreeSet;
use std::sync::Arc;

use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{
    WebPkiSupportedAlgorithms, ring, verify_tls12_signature, verify_tls13_signature,
};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, DistinguishedName, Error as TlsError,
    ServerConfig, SignatureScheme, version,
};

use crate::error::SessionError;
use crate::identity::{Identity, IdentityError, PublicKey};

const ALPN_PROTOCOL: &[u8] = b"lanpad/1";

#[derive(Debug)]
struct PinnedVerifier {
    trusted: BTreeSet<PublicKey>,
    algs: WebPkiSupportedAlgorithms,
}

impl PinnedVerifier {
    fn check_cert(&self, end_entity: &CertificateDer<'_>) -> Result<(), TlsError> {
        let key = PublicKey::from_cert_der(end_entity.as_ref());
        if self.trusted.contains(&key) {
            Ok(())
        } else {
            Err(TlsError::InvalidCertificate(
                CertificateError::UnknownIssuer,
            ))
        }
    }
}

impl ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        self.check_cert(end_entity)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, dss, &self.algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

impl ClientCertVerifier for PinnedVerifier {
    fn offer_client_auth(&self) -> bool {
        true
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, TlsError> {
        self.check_cert(end_entity)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, dss, &self.algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

pub(crate) fn build_client_crypto(
    me: &Identity,
    peer_key: PublicKey,
) -> Result<QuicClientConfig, SessionError> {
    #[expect(deprecated, reason = "ring provider avoids native C/CMake build deps")]
    let provider = Arc::new(ring::default_provider());
    let mut trusted = BTreeSet::new();
    let _ = trusted.insert(peer_key);
    let verifier = Arc::new(PinnedVerifier {
        trusted,
        algs: provider.signature_verification_algorithms,
    });
    let mut tls = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![me.cert_der()], me.private_key_der())?;
    tls.alpn_protocols = vec![ALPN_PROTOCOL.to_vec()];
    Ok(QuicClientConfig::try_from(tls)?)
}

pub(crate) fn build_server_crypto(
    me: &Identity,
    trusted_keys: &[PublicKey],
) -> Result<QuicServerConfig, SessionError> {
    if trusted_keys.is_empty() {
        return Err(SessionError::Identity(IdentityError::NoTrustedPeers));
    }
    let trusted: BTreeSet<PublicKey> = trusted_keys.iter().copied().collect();
    #[expect(deprecated, reason = "ring provider avoids native C/CMake build deps")]
    let provider = Arc::new(ring::default_provider());
    let verifier = Arc::new(PinnedVerifier {
        trusted,
        algs: provider.signature_verification_algorithms,
    });
    let mut tls = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&version::TLS13])?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![me.cert_der()], me.private_key_der())?;
    tls.alpn_protocols = vec![ALPN_PROTOCOL.to_vec()];
    Ok(QuicServerConfig::try_from(tls)?)
}
