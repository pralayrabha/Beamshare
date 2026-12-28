use std::path::Path;

use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::io::AsyncReadExt;

use crate::BeamshareError;

/// Compute the lowercase hex SHA-256 digest of an in-memory slice (e.g. a chunk).
pub fn sha256_hex_bytes(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// Stream a file from disk through SHA-256 using constant 256 KiB memory.
pub async fn sha256_hex_file(path: &Path) -> Result<String, BeamshareError> {
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|e| BeamshareError::Io(format!("open {:?}: {}", path, e)))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .await
            .map_err(|e| BeamshareError::Io(format!("read {:?}: {}", path, e)))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Constant-time comparison of two hex SHA-256 digests.
pub fn digests_match(expected: &str, actual: &str) -> bool {
    let e = expected.trim().to_ascii_lowercase();
    let a = actual.trim().to_ascii_lowercase();
    if e.len() != a.len() || e.is_empty() {
        return false;
    }
    e.as_bytes().ct_eq(a.as_bytes()).into()
}

/// Verify that a file on disk matches an expected SHA-256 digest.
pub async fn verify_file_sha256(path: &Path, expected_hex: &str) -> Result<String, BeamshareError> {
    let actual = sha256_hex_file(path).await?;
    if !digests_match(expected_hex, &actual) {
        return Err(BeamshareError::ChecksumMismatch {
            expected: expected_hex.trim().to_ascii_lowercase(),
            actual,
        });
    }
    Ok(actual)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_known_vector_and_constant_time_eq() {
        let d = sha256_hex_bytes(b"hello");
        assert_eq!(
            d,
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        assert!(digests_match(&d.to_ascii_uppercase(), &d));
        assert!(!digests_match(&"0".repeat(64), &d));
    }
}
