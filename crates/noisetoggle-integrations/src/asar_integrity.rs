use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io;

const DEFAULT_BLOCK_SIZE: usize = 4 * 1024 * 1024;

fn to_lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    to_lower_hex(&digest)
}

pub fn block_size(node: &Value) -> usize {
    node.get("integrity")
        .and_then(|integrity| integrity.get("blockSize"))
        .and_then(|value| value.as_u64())
        .filter(|&n| n > 0)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(DEFAULT_BLOCK_SIZE)
}

pub fn create_integrity(data: &[u8], block_size: usize) -> io::Result<Value> {
    if block_size == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "integrity block size must be positive",
        ));
    }

    let mut blocks = Vec::new();
    for chunk in data.chunks(block_size) {
        blocks.push(json!(sha256_hex(chunk)));
    }
    if data.is_empty() {
        blocks.push(json!(sha256_hex(b"")));
    }

    Ok(json!({
        "algorithm": "SHA256",
        "hash": sha256_hex(data),
        "blockSize": block_size,
        "blocks": blocks,
    }))
}

pub fn assert_integrity(node: &Value, data: &[u8]) -> io::Result<()> {
    let expected = match node.get("integrity") {
        Some(value @ Value::Object(_)) => value,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "The generated main.js entry is missing integrity metadata.",
            ));
        }
    };

    let actual = create_integrity(data, block_size(node))?;
    if *expected != actual {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The generated main.js integrity metadata does not match its contents.",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    const HELLO_SHA256: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

    #[test]
    fn empty_data_fixture() {
        let integrity = create_integrity(b"", DEFAULT_BLOCK_SIZE).unwrap();
        assert_eq!(integrity["algorithm"], json!("SHA256"));
        assert_eq!(integrity["hash"], json!(EMPTY_SHA256));
        assert_eq!(
            integrity["blockSize"].as_u64(),
            Some(DEFAULT_BLOCK_SIZE as u64)
        );
        assert_eq!(integrity["blocks"], json!([EMPTY_SHA256]));

        let node = json!({ "integrity": integrity });
        assert_eq!(block_size(&node), DEFAULT_BLOCK_SIZE);
        assert_integrity(&node, b"").unwrap();
    }

    #[test]
    fn hello_fixture_and_mismatch() {
        let integrity = create_integrity(b"hello", 2).unwrap();
        assert_eq!(integrity["hash"], json!(HELLO_SHA256));
        assert_eq!(integrity["blocks"].as_array().unwrap().len(), 3);
        assert_integrity(&json!({ "integrity": integrity }), b"hello").unwrap();

        let tampered = json!({ "integrity": create_integrity(b"hellp", 2).unwrap() });
        assert!(assert_integrity(&tampered, b"hello").is_err());
    }

    #[test]
    fn missing_or_invalid_integrity_falls_back() {
        assert!(assert_integrity(&json!({}), b"x").is_err());
        assert_eq!(
            block_size(&json!({ "integrity": { "blockSize": 0 } })),
            DEFAULT_BLOCK_SIZE
        );
        assert_eq!(block_size(&json!({ "integrity": { "blockSize": 7 } })), 7);
        assert!(create_integrity(b"x", 0).is_err());
    }
}
