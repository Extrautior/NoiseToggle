//! Pinned ASAR Pickle header primitives, ported from
//! NoiseToggle/BroadcastBridgeMaintenance.cs (WriteHeader L366-383, Align4 L385,
//! AsarArchiveModel.Open L495-517). Little-endian, 4-byte aligned UTF-8 JSON index.
//! Note: key ordering of the serialized index follows serde_json's map type.

use serde_json::Value;
use std::io;

fn overflow() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "ASAR header size overflow")
}

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

/// checked((value + 3) & ~3)
fn align4(value: usize) -> io::Result<usize> {
    value.checked_add(3).map(|v| v & !3).ok_or_else(overflow)
}

/// Decode a packed ASAR header; returns the JSON index and the packed data offset
/// (checked(8L + headerPickleSize)).
pub fn decode_header(bytes: &[u8]) -> io::Result<(Value, usize)> {
    if bytes.len() < 16 {
        return Err(invalid("truncated ASAR header"));
    }
    let mut f = [0u32; 4];
    for (i, slot) in f.iter_mut().enumerate() {
        *slot = u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
    }
    let (pickle_size, payload_size, string_len) = (f[1], f[2], f[3]);
    if f[0] != 4
        || pickle_size < 8
        || payload_size < 4
        || string_len <= 1
        || pickle_size as u64 != payload_size as u64 + 4
        || string_len > payload_size - 4
    {
        return Err(invalid("invalid ASAR header"));
    }
    // Full header incl. padding must be present; this subsumes the string bound.
    let total = 12usize
        .checked_add(payload_size as usize)
        .ok_or_else(overflow)?;
    if bytes.len() < total {
        return Err(invalid("truncated ASAR header"));
    }
    let string_len = string_len as usize;
    let json = std::str::from_utf8(&bytes[16..16 + string_len])
        .map_err(|_| invalid("invalid ASAR header string"))?;
    let root: Value = serde_json::from_str(json).map_err(|_| invalid("invalid ASAR JSON index"))?;
    if !root.is_object() {
        return Err(invalid("invalid ASAR JSON index"));
    }
    Ok((root, 8 + pickle_size as usize))
}

/// Encode a JSON index as a packed ASAR header (WriteHeader).
pub fn encode_header(root: &Value) -> io::Result<Vec<u8>> {
    let json = serde_json::to_vec(root).map_err(|_| invalid("invalid ASAR JSON index"))?;
    let string_len = json.len();
    let payload = align4(4usize.checked_add(string_len).ok_or_else(overflow)?)?;
    let pickle = 4usize.checked_add(payload).ok_or_else(overflow)?;
    let to_u32 = |v: usize| u32::try_from(v).map_err(|_| overflow());
    let mut out = Vec::with_capacity(12 + payload);
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&to_u32(pickle)?.to_le_bytes());
    out.extend_from_slice(&to_u32(payload)?.to_le_bytes());
    out.extend_from_slice(&to_u32(string_len)?.to_le_bytes());
    out.extend_from_slice(&json);
    out.resize(12 + payload, 0); // zero padding: payload - 4 - string_len
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn roundtrip_preserves_index_and_offset() {
        let root = json!({"files": {"a.txt": {"size": 3, "offset": "0"}}});
        let bytes = encode_header(&root).unwrap();
        let (decoded, offset) = decode_header(&bytes).unwrap();
        assert_eq!(decoded, root);
        assert_eq!(offset, bytes.len());
        assert_eq!(
            offset,
            8 + u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize
        );
        assert_eq!(&bytes[0..4], &4u32.to_le_bytes());
        assert_eq!((bytes.len() - 16) % 4, 0);
        let json_size = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        assert!(bytes[16 + json_size..].iter().all(|&b| b == 0));
    }

    #[test]
    fn rejects_bad_headers() {
        let ok = encode_header(&json!({"files": {}})).unwrap();
        assert!(decode_header(&ok[..15]).is_err());
        let mut magic = ok.clone();
        magic[0] = 3;
        assert!(decode_header(&magic).is_err());
        let mut short = ok.clone();
        short[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_header(&short).is_err());
        let mut trunc = ok.clone();
        trunc.pop();
        assert!(decode_header(&trunc).is_err());
        let mut not_json = ok.clone();
        not_json[16] = b'x';
        assert!(decode_header(&not_json).is_err());
    }
}
