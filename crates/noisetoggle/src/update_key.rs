//! Ed25519 public key for NoiseToggle's signed update manifest.
//!
//! This key is intentionally public: it verifies `update-manifest.json` bytes
//! before `app-update` parses them. The matching private seed lives only in the
//! GitHub Actions secret `UPDATE_SIGNING_KEY` and the coordinator's offline
//! backup. Never replace this constant with a private key, and never commit one.

/// Base64 (standard encoding) of the 32-byte Ed25519 public key.
pub const UPDATE_PUBLIC_KEY_B64: &str = "+WROjbVDQak4wKp9MUe7cqgGJ1X8gCw8LSTCKL9WAD8=";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_key_is_a_single_base64_line() {
        assert_eq!(UPDATE_PUBLIC_KEY_B64.len(), 44);
        assert!(UPDATE_PUBLIC_KEY_B64.ends_with('='));
        assert!(!UPDATE_PUBLIC_KEY_B64.contains(['\n', '\r', ' ']));
    }
}
