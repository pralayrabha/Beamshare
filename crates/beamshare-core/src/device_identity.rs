use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::encryption::generate_tls_identity;
use crate::settings::platform_name;
use crate::BeamshareError;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceIdentity {
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    /// Full 64-char hex SHA-256 fingerprint of this device's DER TLS certificate.
    pub cert_fingerprint: String,
    pub cert_der: Vec<u8>,
    #[serde(skip_serializing)]
    pub key_der: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedIdentity {
    device_id: String,
    cert_der_hex: String,
    key_der_hex: String,
}

impl DeviceIdentity {
    /// Load persisted identity + TLS certificate from disk, or generate a fresh one.
    pub fn load_or_create(
        config_dir: &Path,
        device_name: String,
        san_ips: &[String],
    ) -> Result<Self, BeamshareError> {
        let id_path = config_dir.join("identity.json");
        if let Ok(raw) = std::fs::read_to_string(&id_path) {
            if let Ok(saved) = serde_json::from_str::<PersistedIdentity>(&raw) {
                if let (Ok(cert_der), Ok(key_der)) = (
                    hex::decode(&saved.cert_der_hex),
                    hex::decode(&saved.key_der_hex),
                ) {
                    if !cert_der.is_empty() && !key_der.is_empty() {
                        let cert_fingerprint = sha256_fingerprint(&cert_der);
                        return Ok(Self {
                            device_id: saved.device_id,
                            device_name,
                            platform: platform_name(),
                            cert_fingerprint,
                            cert_der,
                            key_der,
                        });
                    }
                }
            }
        }

        let created = Self::generate_ephemeral(device_name, san_ips)?;
        let _ = std::fs::create_dir_all(config_dir);
        let persisted = PersistedIdentity {
            device_id: created.device_id.clone(),
            cert_der_hex: hex::encode(&created.cert_der),
            key_der_hex: hex::encode(&created.key_der),
        };
        if let Ok(json) = serde_json::to_vec_pretty(&persisted) {
            let _ = std::fs::write(&id_path, json);
        }
        Ok(created)
    }

    /// Generate a fresh in-memory device identity and self-signed X.509 certificate.
    pub fn generate_ephemeral(
        device_name: String,
        san_ips: &[String],
    ) -> Result<Self, BeamshareError> {
        let device_id = Uuid::new_v4().to_string();
        let (cert_der, key_der) = generate_tls_identity(&device_id, san_ips)?;
        let cert_fingerprint = sha256_fingerprint(&cert_der);
        Ok(Self {
            device_id,
            device_name,
            platform: platform_name(),
            cert_fingerprint,
            cert_der,
            key_der,
        })
    }

    /// Short 12-char fingerprint suitable for mDNS TXT records and UI display.
    pub fn short_fingerprint(&self) -> String {
        self.cert_fingerprint.chars().take(12).collect()
    }
}

pub fn sha256_fingerprint(cert_der: &[u8]) -> String {
    hex::encode(Sha256::digest(cert_der))
}
