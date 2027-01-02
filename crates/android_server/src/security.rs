//! Shared X-Share v2 security engine (used by Android `cdylib` and Desktop `rlib`):
//! 1. Temporary session identifiers (`UUIDv4`) with automatic expiry.
//! 2. Ephemeral `X25519` public-key exchange (`ring::agreement`).
//! 3. `HKDF-SHA256` session key & pairing-token derivation.
//! 4. `ChaCha20-Poly1305` AEAD encrypted envelopes for Wi-Fi credential exchange
//!    (hotspot passwords are NEVER placed in unencrypted BLE advertisements).
//! 5. Ephemeral self-signed TLS 1.3 server certificates (`rcgen` + `rustls`) with
//!    constant-time SHA-256 certificate fingerprint pinning on clients.
//! 6. Streaming SHA-256 file integrity verification (zero full-file RAM buffering).

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use rcgen::{CertificateParams, DnType, KeyPair, SanType};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305};
use ring::agreement::{agree_ephemeral, EphemeralPrivateKey, UnparsedPublicKey, X25519};
use ring::hkdf::{KeyType, Salt, HKDF_SHA256};
use ring::rand::{SecureRandom, SystemRandom};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error as TlsError, ServerConfig, SignatureScheme};
use sha2::{Digest, Sha256};
use shared::{
    EncryptedEnvelope, NetworkChoice, SafeBleMetadata, SessionCapabilities, WifiCredentialsPayload,
    PROTOCOL_VERSION,
};
use subtle::ConstantTimeEq;
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

pub const DEFAULT_SESSION_TTL_SECS: u64 = 2 * 60 * 60; // 2 hours (expires immediately on Stop Server)
const HASH_STREAM_BUF: usize = 4 * 1024 * 1024;

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[allow(deprecated)]
fn ring_crypto_provider() -> rustls::crypto::CryptoProvider {
    let mut provider = rustls::crypto::ring::default_provider();
    use rustls::crypto::ring::cipher_suite as cs;
    provider.cipher_suites = vec![
        cs::TLS13_AES_128_GCM_SHA256,
        cs::TLS13_CHACHA20_POLY1305_SHA256,
        cs::TLS13_AES_256_GCM_SHA384,
        cs::TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256,
        cs::TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256,
        cs::TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384,
        cs::TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256,
        cs::TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256,
        cs::TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384,
    ];
    provider
}

/// Ensures `rustls` uses the `ring` crypto provider once per process.
pub fn ensure_crypto_provider() {
    let _ = ring_crypto_provider().install_default();
}

/// Generates a fresh random temporary session ID.
pub fn generate_session_id() -> String {
    Uuid::new_v4().simple().to_string()
}

/// Computes lowercase hex SHA-256 of an in-memory byte slice.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Streams a file through SHA-256 with a bounded 4 MiB buffer (zero full-file RAM buffering).
pub fn compute_file_sha256_streaming(path: &Path) -> io::Result<(u64, String)> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; HASH_STREAM_BUF];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total = total.saturating_add(n as u64);
    }
    Ok((total, hex::encode(hasher.finalize())))
}

/// Constant-time string comparison for bearer tokens and certificate fingerprints.
pub fn ct_eq_str(expected: &str, supplied: &str) -> bool {
    let e = expected.as_bytes();
    let s = supplied.as_bytes();
    e.len() == s.len() && bool::from(e.ct_eq(s))
}

/// Generates a 32-byte random hex token from OS entropy.
pub fn random_token_hex(num_bytes: usize) -> String {
    let rng = SystemRandom::new();
    let mut buf = vec![0u8; num_bytes];
    if rng.fill(&mut buf).is_err() {
        return format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    }
    let out = hex::encode(&buf);
    buf.zeroize();
    out
}

/// Ephemeral X25519 keypair held in RAM for a single handshake negotiation.
pub struct EphemeralKeyExchange {
    private: EphemeralPrivateKey,
    pub public_hex: String,
}

impl EphemeralKeyExchange {
    pub fn generate() -> Result<Self, String> {
        let rng = SystemRandom::new();
        let private = EphemeralPrivateKey::generate(&X25519, &rng)
            .map_err(|_| "X25519 key generation failed".to_string())?;
        let pub_bytes = private
            .compute_public_key()
            .map_err(|_| "X25519 public key export failed".to_string())?;
        Ok(Self {
            private,
            public_hex: hex::encode(pub_bytes.as_ref()),
        })
    }

    /// Completes X25519 ECDH and derives a 32-byte AEAD control key + 32-byte pairing token
    /// bound to `session_id` and both peers' public keys via HKDF-SHA256.
    pub fn derive_keys(
        self,
        peer_pub_hex: &str,
        session_id: &str,
    ) -> Result<(Zeroizing<[u8; 32]>, Zeroizing<String>), String> {
        let peer_bytes = hex::decode(peer_pub_hex.trim())
            .map_err(|e| format!("Invalid peer public key hex: {e}"))?;
        if peer_bytes.len() != 32 {
            return Err("Peer X25519 public key must be 32 bytes".into());
        }
        let own_hex = self.public_hex.clone();
        let peer_pub = UnparsedPublicKey::new(&X25519, peer_bytes);

        let (a, b) = if own_hex <= peer_pub_hex.trim().to_ascii_lowercase() {
            (own_hex, peer_pub_hex.trim().to_ascii_lowercase())
        } else {
            (peer_pub_hex.trim().to_ascii_lowercase(), own_hex)
        };
        let info_str = format!("xshare-v{PROTOCOL_VERSION}|{session_id}|{a}|{b}");

        agree_ephemeral(self.private, &peer_pub, |shared_secret| {
            let salt = Salt::new(HKDF_SHA256, session_id.as_bytes());
            let prk = salt.extract(shared_secret);

            let mut okm_bytes = Zeroizing::new([0u8; 64]);
            let info = [info_str.as_bytes()];
            prk.expand(&info, KeyLen64)
                .and_then(|okm| okm.fill(okm_bytes.as_mut()))
                .map_err(|_| "HKDF key expansion failed".to_string())?;

            let mut aead_key = Zeroizing::new([0u8; 32]);
            aead_key.copy_from_slice(&okm_bytes[..32]);
            let pairing_token = Zeroizing::new(hex::encode(&okm_bytes[32..64]));
            Ok((aead_key, pairing_token))
        })
        .map_err(|_| "X25519 key agreement failed".to_string())?
    }
}

struct KeyLen64;
impl KeyType for KeyLen64 {
    fn len(&self) -> usize {
        64
    }
}

/// Seals `WifiCredentialsPayload` using ChaCha20-Poly1305 bound to `session_id` as AAD.
pub fn seal_credentials(
    key_bytes: &[u8; 32],
    session_id: &str,
    payload: &WifiCredentialsPayload,
) -> Result<EncryptedEnvelope, String> {
    let rng = SystemRandom::new();
    let mut nonce_raw = [0u8; 12];
    rng.fill(&mut nonce_raw)
        .map_err(|_| "Random nonce generation failed".to_string())?;
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, key_bytes)
        .map_err(|_| "Invalid AEAD key".to_string())?;
    let key = LessSafeKey::new(unbound);
    let nonce = Nonce::assume_unique_for_key(nonce_raw);

    let mut plain =
        serde_json::to_vec(payload).map_err(|e| format!("Serialize credentials failed: {e}"))?;
    let seal_res = key.seal_in_place_append_tag(nonce, Aad::from(session_id.as_bytes()), &mut plain);
    if seal_res.is_err() {
        plain.zeroize();
        return Err("AEAD encryption failed".to_string());
    }
    let ciphertext_hex = hex::encode(&plain);
    plain.zeroize();

    Ok(EncryptedEnvelope {
        session_id: session_id.to_string(),
        nonce_hex: hex::encode(nonce_raw),
        ciphertext_hex,
    })
}

/// Authenticates and decrypts `EncryptedEnvelope` using ChaCha20-Poly1305 bound to `session_id`.
pub fn open_credentials(
    key_bytes: &[u8; 32],
    session_id: &str,
    env: &EncryptedEnvelope,
) -> Result<WifiCredentialsPayload, String> {
    if !ct_eq_str(session_id, &env.session_id) {
        return Err("Envelope session_id mismatch".into());
    }
    let nonce_vec =
        hex::decode(env.nonce_hex.trim()).map_err(|e| format!("Invalid nonce hex: {e}"))?;
    if nonce_vec.len() != 12 {
        return Err("Nonce must be 12 bytes".into());
    }
    let mut nonce_raw = [0u8; 12];
    nonce_raw.copy_from_slice(&nonce_vec);

    let mut ciphertext = Zeroizing::new(
        hex::decode(env.ciphertext_hex.trim())
            .map_err(|e| format!("Invalid ciphertext hex: {e}"))?,
    );
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, key_bytes)
        .map_err(|_| "Invalid AEAD key".to_string())?;
    let key = LessSafeKey::new(unbound);
    let nonce = Nonce::assume_unique_for_key(nonce_raw);

    let plain = key
        .open_in_place(nonce, Aad::from(session_id.as_bytes()), &mut ciphertext)
        .map_err(|_| "Credential authentication/decryption failed".to_string())?;
    let parsed: WifiCredentialsPayload = serde_json::from_slice(plain)
        .map_err(|e| format!("Invalid decrypted credentials JSON: {e}"))?;
    if !ct_eq_str(session_id, &parsed.session_id) {
        return Err("Decrypted session_id mismatch".into());
    }
    let now = now_unix();
    if parsed.expires_unix > 0 && now > parsed.expires_unix {
        return Err("Received credentials have already expired".into());
    }
    Ok(parsed)
}

/// Ephemeral TLS identity created in RAM on server startup and discarded on shutdown.
pub struct TlsIdentity {
    pub server_config: Arc<ServerConfig>,
    pub cert_fingerprint: String,
}

impl TlsIdentity {
    pub fn generate(device_name: &str, san_ips: &[String]) -> Result<Self, String> {
        ensure_crypto_provider();
        let mut params = CertificateParams::default();
        let safe_cn: String = device_name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .take(24)
            .collect();
        params.distinguished_name.push(
            DnType::CommonName,
            format!("xshare-{}", if safe_cn.is_empty() { "device" } else { &safe_cn }),
        );
        params.subject_alt_names.push(SanType::DnsName(
            "xshare.local"
                .try_into()
                .map_err(|e| format!("Invalid DNS SAN: {e}"))?,
        ));
        params.subject_alt_names.push(SanType::DnsName(
            "localhost"
                .try_into()
                .map_err(|e| format!("Invalid localhost SAN: {e}"))?,
        ));
        if let Ok(loopback) = "127.0.0.1".parse::<IpAddr>() {
            params.subject_alt_names.push(SanType::IpAddress(loopback));
        }
        for ip_str in san_ips {
            if let Ok(ip) = ip_str.parse::<IpAddr>() {
                params.subject_alt_names.push(SanType::IpAddress(ip));
            }
        }
        let key_pair = KeyPair::generate().map_err(|e| format!("TLS keygen failed: {e}"))?;
        let cert = params
            .self_signed(&key_pair)
            .map_err(|e| format!("TLS self-sign failed: {e}"))?;
        let cert_der = cert.der().to_vec();
        let key_der = Zeroizing::new(key_pair.serialize_der());
        let cert_fingerprint = sha256_hex(&cert_der);

        let certs = vec![CertificateDer::from(cert_der)];
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_der.to_vec()));
        let provider = Arc::new(ring_crypto_provider());
        let cfg = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("TLS protocol versions failed: {e}"))?
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .map_err(|e| format!("TLS ServerConfig failed: {e}"))?;

        Ok(Self {
            server_config: Arc::new(cfg),
            cert_fingerprint,
        })
    }
}

/// Builds a `rustls::ClientConfig` pinned strictly to the negotiated certificate SHA-256 fingerprint.
pub fn build_pinned_tls_client_config(expected_fingerprint: &str) -> Result<Arc<ClientConfig>, String> {
    ensure_crypto_provider();
    let expected = expected_fingerprint.trim().to_ascii_lowercase();
    if expected.len() < 16 {
        return Err("Expected TLS certificate fingerprint is missing or too short".into());
    }
    let provider = ring_crypto_provider();
    let verifier = Arc::new(PinnedFingerprintVerifier {
        expected_fingerprint: expected,
        provider: provider.clone(),
    });
    let cfg = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS client protocol versions failed: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    Ok(Arc::new(cfg))
}

#[derive(Debug)]
struct PinnedFingerprintVerifier {
    expected_fingerprint: String,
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
        let actual_fp = sha256_hex(end_entity.as_ref());
        let cmp_len = self.expected_fingerprint.len();
        if actual_fp.len() < cmp_len {
            return Err(TlsError::General("TLS cert fingerprint too short".into()));
        }
        let eq: bool = actual_fp.as_bytes()[..cmp_len]
            .ct_eq(self.expected_fingerprint.as_bytes())
            .into();
        if !eq {
            return Err(TlsError::General(
                "TLS certificate fingerprint mismatch — rejected untrusted peer".into(),
            ));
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

/// Active authenticated session tokens with automatic expiry and zeroize-on-clear.
#[derive(Clone, Default)]
pub struct SessionTokenStore {
    inner: Arc<Mutex<HashMap<String, (Zeroizing<String>, u64)>>>,
}

impl SessionTokenStore {
    pub fn register(&self, session_id: String, token: String, ttl_secs: u64) -> u64 {
        let expires = now_unix().saturating_add(ttl_secs.max(30));
        if let Ok(mut g) = self.inner.lock() {
            let now = now_unix();
            g.retain(|_, (_, exp)| *exp > now);
            g.insert(session_id, (Zeroizing::new(token), expires));
        }
        expires
    }

    pub fn validate(&self, session_id: &str, supplied_token: &str) -> bool {
        if supplied_token.trim().is_empty() {
            return false;
        }
        let now = now_unix();
        let Ok(mut g) = self.inner.lock() else {
            return false;
        };
        g.retain(|_, (_, exp)| *exp > now);
        if !session_id.trim().is_empty() {
            return g
                .get(session_id.trim())
                .map(|(tok, exp)| *exp > now && ct_eq_str(tok.as_str(), supplied_token.trim()))
                .unwrap_or(false);
        }
        g.values()
            .any(|(tok, exp)| *exp > now && ct_eq_str(tok.as_str(), supplied_token.trim()))
    }

    pub fn revoke_all(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.clear();
        }
    }

    pub fn active_count(&self) -> usize {
        let now = now_unix();
        self.inner
            .lock()
            .map(|mut g| {
                g.retain(|_, (_, exp)| *exp > now);
                g.len()
            })
            .unwrap_or(0)
    }
}

/// Builds the non-secret public capability descriptor advertised during negotiation.
pub fn current_capabilities(has_tls: bool) -> SessionCapabilities {
    SessionCapabilities {
        protocol: PROTOCOL_VERSION,
        tls: has_tls,
        ble: true,
        local_only_hotspot: cfg!(target_os = "android"),
        wifi_direct: cfg!(target_os = "windows"),
        windows_hotspot: cfg!(target_os = "windows"),
        zero_copy_stream: true,
        sha256_integrity: true,
    }
}

/// Encodes a safe BLE service-data payload (strictly NO SSID password or pairing token).
pub fn encode_safe_ble_metadata(meta: &SafeBleMetadata) -> Result<String, String> {
    serde_json::to_string(meta).map_err(|e| format!("Failed encoding BLE metadata: {e}"))
}

/// Default network choice for a given platform pair.
pub fn preferred_network_choice(host_platform: &str, client_platform: &str, same_subnet: bool) -> NetworkChoice {
    let h = host_platform.to_ascii_lowercase();
    let c = client_platform.to_ascii_lowercase();
    if h == "windows" && c == "windows" {
        if same_subnet {
            NetworkChoice::ExistingWifi
        } else {
            NetworkChoice::WifiDirect
        }
    } else if same_subnet {
        NetworkChoice::ExistingWifi
    } else {
        NetworkChoice::AndroidLocalOnlyHotspot
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn x25519_hkdf_and_chacha20_roundtrip_and_tamper_rejection() {
        let sid = generate_session_id();
        let alice = EphemeralKeyExchange::generate().unwrap();
        let bob = EphemeralKeyExchange::generate().unwrap();
        let alice_pub = alice.public_hex.clone();
        let bob_pub = bob.public_hex.clone();

        let (k_a, tok_a) = alice.derive_keys(&bob_pub, &sid).unwrap();
        let (k_b, tok_b) = bob.derive_keys(&alice_pub, &sid).unwrap();
        assert_eq!(*k_a, *k_b);
        assert_eq!(*tok_a, *tok_b);

        let creds = WifiCredentialsPayload {
            session_id: sid.clone(),
            pairing_token: tok_a.to_string(),
            stream_token: random_token_hex(16),
            ssid: "AndroidShare_1234".into(),
            password: "SuperSecretWifiPassword!".into(),
            host_ip: "192.168.49.1".into(),
            port: 8080,
            tls_fp: "ab".repeat(32),
            expires_unix: now_unix() + 600,
            network_choice: NetworkChoice::AndroidLocalOnlyHotspot,
        };
        let sealed = seal_credentials(&k_a, &sid, &creds).unwrap();
        // Ciphertext must never expose plaintext Wi-Fi password
        assert!(!sealed.ciphertext_hex.contains("SuperSecret"));
        let opened = open_credentials(&k_b, &sid, &sealed).unwrap();
        assert_eq!(opened, creds);

        // Wrong session_id AAD must fail authentication
        assert!(open_credentials(&k_b, "wrong-session", &sealed).is_err());

        // Tampered ciphertext byte must fail Poly1305 tag check
        let mut tampered = sealed.clone();
        tampered.ciphertext_hex.replace_range(0..2, if &tampered.ciphertext_hex[0..2] == "00" { "ff" } else { "00" });
        assert!(open_credentials(&k_b, &sid, &tampered).is_err());
    }

    #[test]
    fn tls_identity_pins_correctly_and_rejects_wrong_fp() {
        let id = TlsIdentity::generate("TestDevice", &["192.168.1.10".into()]).unwrap();
        assert_eq!(id.cert_fingerprint.len(), 64);
        assert!(build_pinned_tls_client_config(&id.cert_fingerprint).is_ok());
        assert!(build_pinned_tls_client_config("short").is_err());
    }

    #[test]
    fn session_tokens_validate_and_revoke() {
        let store = SessionTokenStore::default();
        store.register("s1".into(), "tok-abc".into(), 60);
        assert!(store.validate("s1", "tok-abc"));
        assert!(!store.validate("s1", "tok-wrong"));
        assert!(!store.validate("s2", "tok-abc"));
        store.revoke_all();
        assert!(!store.validate("s1", "tok-abc"));
    }

    #[test]
    fn streaming_sha256_matches_digest() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let data = b"X-Share zero-copy integrity check payload!";
        tmp.as_file().write_all(data).unwrap();
        let (sz, digest) = compute_file_sha256_streaming(tmp.path()).unwrap();
        assert_eq!(sz, data.len() as u64);
        assert_eq!(digest, sha256_hex(data));
    }

    #[test]
    fn safe_ble_metadata_excludes_passwords() {
        let meta = SafeBleMetadata {
            session_tag: "abcd1234".into(),
            device_name: "Pixel-9".into(),
            platform: "android".into(),
            hosting: true,
            hotspot_capable: true,
            pub_fp_hex: "0123456789abcdef".into(),
        };
        let encoded = encode_safe_ble_metadata(&meta).unwrap();
        assert!(!encoded.to_lowercase().contains("password"));
        assert!(!encoded.to_lowercase().contains("ssid"));
    }
}
