use std::collections::HashMap;
use std::time::{Duration, Instant};

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use tokio::sync::RwLock;
use x25519_dalek::{EphemeralSecret, PublicKey};
use zeroize::Zeroize;

use crate::BeamDropError;

type HmacSha256 = Hmac<Sha256>;

pub const MAX_PIN_FAILURES: u32 = 5;
pub const LOCKOUT_DURATION: Duration = Duration::from_secs(15);
pub const SESSION_TTL: Duration = Duration::from_secs(12 * 3600);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairedSession {
    pub token: String,
    pub client_name: String,
    pub client_ip: String,
    pub paired_via: String,
    #[serde(skip)]
    pub created_at: Option<Instant>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PairingStatus {
    pub pin: String,
    pub qr_token: String,
    pub auto_rotate_pin: bool,
    pub paired_device_count: usize,
    pub attempts_remaining: u32,
    pub locked_out_secs: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RemotePairingStatus {
    pub authenticated: bool,
    pub is_host: bool,
    pub attempts_remaining: u32,
    pub locked_out_secs: u64,
    pub client_name: Option<String>,
}

struct PairingInner {
    pin: String,
    qr_token: String,
    host_token: String,
    auto_rotate_pin: bool,
    sessions: HashMap<String, PairedSession>,
    global_failures: u32,
    ip_failures: HashMap<String, u32>,
    ip_lockout_until: HashMap<String, Instant>,
    global_lockout_until: Option<Instant>,
}

/// Manages one-time 6-digit PINs, QR pairing tokens, session tokens, and brute-force lockouts.
pub struct PairingManager {
    inner: RwLock<PairingInner>,
}

impl PairingManager {
    pub fn new(auto_rotate_pin: bool) -> Self {
        Self {
            inner: RwLock::new(PairingInner {
                pin: generate_pin(),
                qr_token: generate_hex_token(32),
                host_token: generate_hex_token(32),
                auto_rotate_pin,
                sessions: HashMap::new(),
                global_failures: 0,
                ip_failures: HashMap::new(),
                ip_lockout_until: HashMap::new(),
                global_lockout_until: None,
            }),
        }
    }

    pub async fn host_token(&self) -> String {
        self.inner.read().await.host_token.clone()
    }

    pub async fn verify_host_token(&self, candidate: &str) -> bool {
        let inner = self.inner.read().await;
        ct_eq(inner.host_token.as_bytes(), candidate.as_bytes())
    }

    pub async fn status(&self) -> PairingStatus {
        let mut inner = self.inner.write().await;
        Self::prune_expired(&mut inner);
        let locked = inner
            .global_lockout_until
            .and_then(|u| u.checked_duration_since(Instant::now()))
            .map(|d| d.as_secs().max(1))
            .unwrap_or(0);
        let remaining = MAX_PIN_FAILURES.saturating_sub(inner.global_failures);
        PairingStatus {
            pin: inner.pin.clone(),
            qr_token: inner.qr_token.clone(),
            auto_rotate_pin: inner.auto_rotate_pin,
            paired_device_count: inner.sessions.len(),
            attempts_remaining: remaining,
            locked_out_secs: locked,
        }
    }

    pub async fn remote_status(&self, client_ip: &str, token: Option<&str>, is_host: bool) -> RemotePairingStatus {
        let mut inner = self.inner.write().await;
        Self::prune_expired(&mut inner);
        let locked = Self::remaining_lockout(&inner, client_ip);
        let fails = inner.ip_failures.get(client_ip).copied().unwrap_or(0);
        let remaining = MAX_PIN_FAILURES.saturating_sub(fails);
        let (authenticated, client_name) = if is_host {
            (true, Some("Local Host".to_string()))
        } else if let Some(tok) = token {
            if let Some(sess) = Self::find_session(&inner, tok) {
                (true, Some(sess.client_name.clone()))
            } else {
                (false, None)
            }
        } else {
            (false, None)
        };
        RemotePairingStatus {
            authenticated,
            is_host,
            attempts_remaining: remaining,
            locked_out_secs: locked,
            client_name,
        }
    }

    pub async fn current_pin(&self) -> String {
        self.inner.read().await.pin.clone()
    }

    pub async fn rotate_pin(&self) -> (String, String) {
        let mut inner = self.inner.write().await;
        inner.pin = generate_pin();
        inner.qr_token = generate_hex_token(32);
        inner.global_failures = 0;
        inner.ip_failures.clear();
        inner.global_lockout_until = None;
        (inner.pin.clone(), inner.qr_token.clone())
    }

    pub async fn set_auto_rotate(&self, enabled: bool) {
        self.inner.write().await.auto_rotate_pin = enabled;
    }

    pub async fn revoke_all_sessions(&self) -> usize {
        let mut inner = self.inner.write().await;
        let count = inner.sessions.len();
        inner.sessions.clear();
        inner.pin = generate_pin();
        inner.qr_token = generate_hex_token(32);
        count
    }

    pub async fn list_sessions(&self) -> Vec<PairedSession> {
        let mut inner = self.inner.write().await;
        Self::prune_expired(&mut inner);
        inner
            .sessions
            .values()
            .map(|s| PairedSession {
                token: String::new(), // Never leak session tokens in list responses.
                client_name: s.client_name.clone(),
                client_ip: s.client_ip.clone(),
                paired_via: s.paired_via.clone(),
                created_at: None,
            })
            .collect()
    }

    pub async fn validate_session(&self, token: &str) -> Option<PairedSession> {
        let mut inner = self.inner.write().await;
        Self::prune_expired(&mut inner);
        Self::find_session(&inner, token).cloned()
    }

    /// Check brute-force lockout before a native peer handshake attempt.
    pub async fn check_peer_lockout(&self, client_ip: &str) -> Result<(), BeamDropError> {
        let inner = self.inner.read().await;
        let secs = Self::remaining_lockout(&inner, client_ip);
        if secs > 0 {
            return Err(BeamDropError::RateLimited(secs));
        }
        Ok(())
    }

    /// Record a failed native peer PIN handshake; rotates PIN after MAX_PIN_FAILURES.
    pub async fn record_failed_pin(&self, client_ip: &str) -> (u32, bool, u64) {
        let mut inner = self.inner.write().await;
        Self::apply_failure(&mut inner, client_ip)
    }

    /// Record a successful native peer PIN handshake.
    pub async fn record_successful_peer_pin(&self, client_ip: &str) -> bool {
        let mut inner = self.inner.write().await;
        inner.ip_failures.remove(client_ip);
        inner.ip_lockout_until.remove(client_ip);
        inner.global_failures = 0;
        inner.global_lockout_until = None;
        if inner.auto_rotate_pin {
            inner.pin = generate_pin();
            inner.qr_token = generate_hex_token(32);
            return true;
        }
        false
    }

    /// Verify a 6-digit PIN or one-time QR token and issue a CSPRNG session token.
    pub async fn verify_and_issue_session(
        &self,
        pin: Option<&str>,
        qr_token: Option<&str>,
        client_name: String,
        client_ip: String,
    ) -> Result<(PairedSession, bool), BeamDropError> {
        let mut inner = self.inner.write().await;
        Self::prune_expired(&mut inner);

        let locked = Self::remaining_lockout(&inner, &client_ip);
        if locked > 0 {
            return Err(BeamDropError::RateLimited(locked));
        }

        let paired_via = if let Some(qt) = qr_token.filter(|s| !s.is_empty()) {
            if ct_eq(inner.qr_token.as_bytes(), qt.trim().as_bytes()) {
                "qr".to_string()
            } else {
                let (remaining, rotated, lock_secs) = Self::apply_failure(&mut inner, &client_ip);
                if rotated {
                    return Err(BeamDropError::RateLimited(lock_secs));
                }
                return Err(BeamDropError::Auth(format!(
                    "Invalid or expired QR pairing code ({} attempts remaining)",
                    remaining
                )));
            }
        } else if let Some(p) = pin.filter(|s| !s.is_empty()) {
            let digits: String = p.chars().filter(|c| c.is_ascii_digit()).collect();
            if digits.len() == 6 && ct_eq(inner.pin.as_bytes(), digits.as_bytes()) {
                "pin".to_string()
            } else {
                let (remaining, rotated, lock_secs) = Self::apply_failure(&mut inner, &client_ip);
                if rotated {
                    return Err(BeamDropError::Auth(format!(
                        "Too many wrong PIN attempts. A fresh PIN has been generated; wait {}s before retrying.",
                        lock_secs
                    )));
                }
                return Err(BeamDropError::Auth(format!(
                    "Wrong PIN ({} attempts remaining)",
                    remaining
                )));
            }
        } else {
            return Err(BeamDropError::BadRequest("Provide a 6-digit PIN or QR pairing code".into()));
        };

        // Reset failure counters on successful pair.
        inner.ip_failures.remove(&client_ip);
        inner.ip_lockout_until.remove(&client_ip);
        inner.global_failures = 0;
        inner.global_lockout_until = None;

        let token = generate_hex_token(32);
        let safe_name: String = if client_name.trim().is_empty() {
            format!("Browser ({})", client_ip)
        } else {
            client_name.trim().chars().take(48).collect()
        };
        let session = PairedSession {
            token: token.clone(),
            client_name: safe_name,
            client_ip,
            paired_via,
            created_at: Some(Instant::now()),
        };
        inner.sessions.insert(token, session.clone());

        let rotated = if inner.auto_rotate_pin {
            inner.pin = generate_pin();
            inner.qr_token = generate_hex_token(32);
            true
        } else {
            false
        };

        Ok((session, rotated))
    }

    fn apply_failure(inner: &mut PairingInner, client_ip: &str) -> (u32, bool, u64) {
        let count = inner.ip_failures.entry(client_ip.to_string()).or_insert(0);
        *count += 1;
        inner.global_failures = inner.global_failures.saturating_add(1);
        let ip_count = *count;
        let global_count = inner.global_failures;

        if ip_count >= MAX_PIN_FAILURES || global_count >= MAX_PIN_FAILURES * 2 {
            let until = Instant::now() + LOCKOUT_DURATION;
            inner.ip_lockout_until.insert(client_ip.to_string(), until);
            inner.ip_failures.insert(client_ip.to_string(), 0);
            if global_count >= MAX_PIN_FAILURES {
                inner.global_lockout_until = Some(until);
                inner.global_failures = 0;
                inner.pin = generate_pin();
                inner.qr_token = generate_hex_token(32);
            }
            (0, true, LOCKOUT_DURATION.as_secs())
        } else {
            (MAX_PIN_FAILURES.saturating_sub(ip_count), false, 0)
        }
    }

    fn remaining_lockout(inner: &PairingInner, client_ip: &str) -> u64 {
        let now = Instant::now();
        let ip_secs = inner
            .ip_lockout_until
            .get(client_ip)
            .and_then(|u| u.checked_duration_since(now))
            .map(|d| d.as_secs().max(1))
            .unwrap_or(0);
        let global_secs = inner
            .global_lockout_until
            .and_then(|u| u.checked_duration_since(now))
            .map(|d| d.as_secs().max(1))
            .unwrap_or(0);
        ip_secs.max(global_secs)
    }

    fn find_session<'a>(inner: &'a PairingInner, candidate: &str) -> Option<&'a PairedSession> {
        // Constant-time scan avoids timing side-channels on bearer token lookup.
        let mut matched: Option<&PairedSession> = None;
        for (k, v) in &inner.sessions {
            if ct_eq(k.as_bytes(), candidate.as_bytes()) {
                matched = Some(v);
            }
        }
        matched
    }

    fn prune_expired(inner: &mut PairingInner) {
        let now = Instant::now();
        inner.sessions.retain(|_, s| {
            s.created_at
                .map(|t| now.duration_since(t) < SESSION_TTL)
                .unwrap_or(false)
        });
        inner.ip_lockout_until.retain(|_, until| *until > now);
        if let Some(u) = inner.global_lockout_until {
            if u <= now {
                inner.global_lockout_until = None;
            }
        }
    }
}

pub fn generate_pin() -> String {
    // Rejection sampling avoids modulo bias across 0..1_000_000.
    let limit = u32::MAX - (u32::MAX % 1_000_000);
    loop {
        let v = OsRng.next_u32();
        if v < limit {
            return format!("{:06}", v % 1_000_000);
        }
    }
}

pub fn generate_hex_token(num_bytes: usize) -> String {
    let mut buf = vec![0u8; num_bytes];
    OsRng.fill_bytes(&mut buf);
    hex::encode(buf)
}

pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.ct_eq(b).into()
}

/// Ephemeral X25519 keypair + nonce for our encrypted native peer channel.
pub struct EphemeralKeyPair {
    secret: EphemeralSecret,
    pub public: [u8; 32],
    pub nonce: [u8; 32],
}

impl EphemeralKeyPair {
    pub fn generate() -> Self {
        let secret = EphemeralSecret::random_from_rng(OsRng);
        let public = *PublicKey::from(&secret).as_bytes();
        let mut nonce = [0u8; 32];
        OsRng.fill_bytes(&mut nonce);
        Self {
            secret,
            public,
            nonce,
        }
    }

    pub fn derive_channel(
        self,
        peer_public: [u8; 32],
        client_nonce: &[u8; 32],
        server_nonce: &[u8; 32],
        pin: &str,
        is_client: bool,
    ) -> Result<EncryptedChannel, BeamDropError> {
        let peer_pk = PublicKey::from(peer_public);
        let mut shared = self.secret.diffie_hellman(&peer_pk).to_bytes();

        let mut salt = [0u8; 64];
        salt[..32].copy_from_slice(client_nonce);
        salt[32..].copy_from_slice(server_nonce);

        let hk = Hkdf::<Sha256>::new(Some(&salt), &shared);
        shared.zeroize();

        let mut info = Vec::with_capacity(32 + pin.len());
        info.extend_from_slice(b"beamdrop-e2e-v1|");
        info.extend_from_slice(pin.trim().as_bytes());

        let mut okm = [0u8; 96];
        hk.expand(&info, &mut okm)
            .map_err(|_| BeamDropError::Crypto("HKDF expansion failed".into()))?;
        info.zeroize();

        let mut c2s_key = [0u8; 32];
        let mut s2c_key = [0u8; 32];
        let mut auth_key = [0u8; 32];
        c2s_key.copy_from_slice(&okm[0..32]);
        s2c_key.copy_from_slice(&okm[32..64]);
        auth_key.copy_from_slice(&okm[64..96]);
        okm.zeroize();

        let (send_key, recv_key) = if is_client {
            (c2s_key, s2c_key)
        } else {
            (s2c_key, c2s_key)
        };

        let send_cipher = ChaCha20Poly1305::new(Key::from_slice(&send_key));
        let recv_cipher = ChaCha20Poly1305::new(Key::from_slice(&recv_key));

        let mut mac_c = <HmacSha256 as Mac>::new_from_slice(&auth_key)
            .map_err(|_| BeamDropError::Crypto("HMAC init failed".into()))?;
        mac_c.update(b"client-confirm");
        mac_c.update(&salt);
        let client_confirm: [u8; 32] = mac_c.finalize().into_bytes().into();

        let mut mac_s = <HmacSha256 as Mac>::new_from_slice(&auth_key)
            .map_err(|_| BeamDropError::Crypto("HMAC init failed".into()))?;
        mac_s.update(b"server-confirm");
        mac_s.update(&salt);
        let server_confirm: [u8; 32] = mac_s.finalize().into_bytes().into();
        auth_key.zeroize();

        Ok(EncryptedChannel {
            send_cipher,
            recv_cipher,
            send_counter: 0,
            recv_counter: 0,
            client_confirm,
            server_confirm,
        })
    }
}

/// Stateful bidirectional ChaCha20-Poly1305 AEAD stream with monotonic 96-bit counter nonces.
pub struct EncryptedChannel {
    send_cipher: ChaCha20Poly1305,
    recv_cipher: ChaCha20Poly1305,
    send_counter: u64,
    recv_counter: u64,
    pub client_confirm: [u8; 32],
    pub server_confirm: [u8; 32],
}

impl EncryptedChannel {
    pub fn encrypt(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, BeamDropError> {
        let counter = self.send_counter;
        self.send_counter = self
            .send_counter
            .checked_add(1)
            .ok_or_else(|| BeamDropError::Crypto("nonce counter overflow".into()))?;
        let nonce_bytes = counter_nonce(counter);
        let aad = counter.to_be_bytes();
        self.send_cipher
            .encrypt(
                Nonce::from_slice(&nonce_bytes),
                Payload {
                    msg: plaintext,
                    aad: &aad,
                },
            )
            .map_err(|_| BeamDropError::Crypto("AEAD encryption failed".into()))
    }

    pub fn decrypt(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>, BeamDropError> {
        let counter = self.recv_counter;
        self.recv_counter = self
            .recv_counter
            .checked_add(1)
            .ok_or_else(|| BeamDropError::Crypto("nonce counter overflow".into()))?;
        let nonce_bytes = counter_nonce(counter);
        let aad = counter.to_be_bytes();
        self.recv_cipher
            .decrypt(
                Nonce::from_slice(&nonce_bytes),
                Payload {
                    msg: ciphertext,
                    aad: &aad,
                },
            )
            .map_err(|_| BeamDropError::Auth("Decryption failed (wrong PIN or tampered frame)".into()))
    }
}

fn counter_nonce(counter: u64) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[4..12].copy_from_slice(&counter.to_be_bytes());
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x25519_pin_bound_channel_round_trips_and_rejects_wrong_pin() {
        let client_kp = EphemeralKeyPair::generate();
        let server_kp = EphemeralKeyPair::generate();
        let c_pub = client_kp.public;
        let s_pub = server_kp.public;
        let c_nonce = client_kp.nonce;
        let s_nonce = server_kp.nonce;

        let mut client = client_kp
            .derive_channel(s_pub, &c_nonce, &s_nonce, "482910", true)
            .unwrap();
        let mut server = server_kp
            .derive_channel(c_pub, &c_nonce, &s_nonce, "482910", false)
            .unwrap();

        assert!(ct_eq(&client.client_confirm, &server.client_confirm));
        assert!(ct_eq(&client.server_confirm, &server.server_confirm));

        let ct = client.encrypt(b"offline hotspot payload").unwrap();
        let pt = server.decrypt(&ct).unwrap();
        assert_eq!(pt, b"offline hotspot payload");

        // Wrong PIN derives completely different keys and fails AEAD tag check.
        let c2 = EphemeralKeyPair::generate();
        let s2 = EphemeralKeyPair::generate();
        let c2_pub = c2.public;
        let s2_pub = s2.public;
        let c2_nonce = c2.nonce;
        let s2_nonce = s2.nonce;
        let mut client_bad = c2
            .derive_channel(s2_pub, &c2_nonce, &s2_nonce, "000000", true)
            .unwrap();
        let mut server_ok = s2
            .derive_channel(c2_pub, &c2_nonce, &s2_nonce, "111111", false)
            .unwrap();
        assert!(!ct_eq(&client_bad.client_confirm, &server_ok.client_confirm));
        let ct2 = client_bad.encrypt(b"secret").unwrap();
        assert!(server_ok.decrypt(&ct2).is_err());
    }
}
