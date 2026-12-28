use std::net::IpAddr;
use std::sync::Arc;

use rcgen::{CertificateParams, DnType, KeyPair, SanType};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error as TlsError, ServerConfig, SignatureScheme};
use subtle::ConstantTimeEq;

use crate::device_identity::sha256_fingerprint;
use crate::BeamshareError;

/// Ensure rustls's `ring` crypto provider is installed once per process.
pub fn ensure_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Generate a self-signed X.509 certificate + PKCS#8 private key for TLS 1.3 P2P links.
pub fn generate_tls_identity(
    device_id: &str,
    san_ips: &[String],
) -> Result<(Vec<u8>, Vec<u8>), BeamshareError> {
    let mut params = CertificateParams::default();
    params
        .distinguished_name
        .push(DnType::CommonName, format!("beamshare-{}", &device_id[..device_id.len().min(8)]));
    params.subject_alt_names.push(SanType::DnsName(
        "beamshare.local"
            .try_into()
            .map_err(|e| BeamshareError::Crypto(format!("invalid DNS SAN: {e}")))?,
    ));
    params.subject_alt_names.push(SanType::DnsName(
        "localhost"
            .try_into()
            .map_err(|e| BeamshareError::Crypto(format!("invalid localhost SAN: {e}")))?,
    ));
    if let Ok(loopback) = "127.0.0.1".parse::<IpAddr>() {
        params.subject_alt_names.push(SanType::IpAddress(loopback));
    }
    for ip_str in san_ips {
        if let Ok(ip) = ip_str.parse::<IpAddr>() {
            params.subject_alt_names.push(SanType::IpAddress(ip));
        }
    }

    let key_pair = KeyPair::generate().map_err(|e| BeamshareError::Crypto(e.to_string()))?;
    let cert = params
        .self_signed(&key_pair)
        .map_err(|e| BeamshareError::Crypto(e.to_string()))?;
    Ok((cert.der().to_vec(), key_pair.serialize_der()))
}

/// Build a `tokio_rustls` TLS server config from this device's certificate & key DER bytes.
pub fn build_tls_server_config(
    cert_der: &[u8],
    key_der: &[u8],
) -> Result<Arc<ServerConfig>, BeamshareError> {
    ensure_crypto_provider();
    let certs = vec![CertificateDer::from(cert_der.to_vec())];
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_der.to_vec()));
    let cfg = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| BeamshareError::Crypto(format!("TLS server config: {e}")))?;
    Ok(Arc::new(cfg))
}

/// Build a `tokio_rustls` TLS client config.
///
/// If `expected_fingerprint` is supplied (from mDNS/DNS-SD TXT or UDP discovery),
/// the server certificate's SHA-256 fingerprint is strictly pinned in constant time
/// to defeat LAN MITM attacks.
pub fn build_tls_client_config(
    expected_fingerprint: Option<String>,
) -> Result<Arc<ClientConfig>, BeamshareError> {
    ensure_crypto_provider();
    let verifier = Arc::new(PinnedFingerprintVerifier {
        expected_fingerprint: expected_fingerprint
            .map(|f| f.trim().to_ascii_lowercase())
            .filter(|f| !f.is_empty()),
        provider: rustls::crypto::ring::default_provider(),
    });
    let cfg = ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    Ok(Arc::new(cfg))
}

#[derive(Debug)]
struct PinnedFingerprintVerifier {
    expected_fingerprint: Option<String>,
    provider: rustls::crypto::CryptoProvider,
}

impl ServerCertVerifier for PinnedFingerprintVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        let actual_fp = sha256_fingerprint(end_entity.as_ref());
        if let Some(ref expected) = self.expected_fingerprint {
            // Support both full 64-char SHA-256 fingerprints and 12+ char mDNS TXT prefixes.
            let cmp_len = expected.len();
            if cmp_len < 12 || actual_fp.len() < cmp_len {
                return Err(TlsError::General("TLS certificate fingerprint length invalid".into()));
            }
            let eq: bool = actual_fp.as_bytes()[..cmp_len]
                .ct_eq(expected.as_bytes())
                .into();
            if !eq {
                return Err(TlsError::General(
                    "TLS certificate fingerprint mismatch — possible MITM device".into(),
                ));
            }
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}
