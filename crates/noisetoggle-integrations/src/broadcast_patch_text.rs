//! Pure port of the pinned NoiseToggle `BroadcastBridgeMaintenance` marker logic.
//!
//! This module performs no filesystem, network, or process interaction. The
//! caller supplies the original `main.js` bytes and the bridge payload text.

use std::io::{self, ErrorKind};

pub const BEGIN_MARKER: &str = "/* NoiseToggle Broadcast Bridge BEGIN */";
pub const END_MARKER: &str = "/* NoiseToggle Broadcast Bridge END */";
pub const BRIDGE_PAYLOAD: &str = include_str!("broadcast_payload/bridge.js");
pub const LEGACY_MARKERS: [&str; 2] = [
    "/* NoiseToggle Broadcast Bridge v4 */",
    "/* NoiseToggle Broadcast Bridge v5 */",
];

/// Every marker that identifies a NoiseToggle bridge in `main.js`.
pub const ALL_MARKERS: [&str; 3] = [BEGIN_MARKER, LEGACY_MARKERS[0], LEGACY_MARKERS[1]];

pub fn count_occurrences(value: &str, marker: &str) -> usize {
    if marker.is_empty() {
        return 0;
    }
    let mut count = 0usize;
    let mut position = 0usize;
    while let Some(found) = value[position..].find(marker) {
        count += 1;
        position += found + marker.len();
    }
    count
}

pub fn contains_any_bridge_marker(value: &str) -> bool {
    value.contains(BEGIN_MARKER) || LEGACY_MARKERS.iter().any(|m| value.contains(m))
}

pub fn remove_bridge_blocks(source: &str) -> String {
    let mut result = source.to_string();
    while let Some(begin) = result.find(BEGIN_MARKER) {
        let search_from = begin + BEGIN_MARKER.len();
        let end = result[search_from..]
            .find(END_MARKER)
            .map(|i| search_from + i);
        result = match end {
            Some(end) => {
                let mut next = String::with_capacity(result.len());
                next.push_str(&result[..begin]);
                next.push_str(&result[end + END_MARKER.len()..]);
                next
            }
            None => result[..begin].to_string(),
        };
    }

    for marker in LEGACY_MARKERS {
        if let Some(index) = result.find(marker) {
            result.truncate(index);
        }
    }

    result.trim_end().to_string()
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

/// Port of `ReadBridgePayload` validation only (payload text is supplied).
fn validate_bridge_payload(bridge: &str) -> io::Result<&str> {
    let trimmed = bridge.trim();
    if count_occurrences(trimmed, BEGIN_MARKER) != 1 || count_occurrences(trimmed, END_MARKER) != 1
    {
        return Err(invalid("The bundled bridge payload is malformed."));
    }
    Ok(trimmed)
}

/// Pure port of the `main.js` patch operation: strip existing bridge blocks,
/// append the supplied bridge payload, and verify exactly one complete block.
pub fn patch_main(original: &[u8], bridge_asset: &str) -> io::Result<Vec<u8>> {
    let original_main = String::from_utf8_lossy(original);
    let bridge = validate_bridge_payload(bridge_asset)?;

    let mut patched = remove_bridge_blocks(&original_main);
    patched.push('\n');
    patched.push_str(bridge);
    patched.push('\n');

    if count_occurrences(&patched, BEGIN_MARKER) != 1
        || count_occurrences(&patched, END_MARKER) != 1
    {
        return Err(invalid(
            "The native bridge payload did not produce exactly one complete bridge block.",
        ));
    }

    Ok(patched.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    const BRIDGE: &str = "/* NoiseToggle Broadcast Bridge BEGIN */\nbootstrap();\n/* NoiseToggle Broadcast Bridge END */";

    #[test]
    fn strips_blocks_and_appends() {
        let source = format!("head();\n{}\ntail();\n", BRIDGE);
        let out = patch_main(source.as_bytes(), BRIDGE).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text, format!("head();\n\ntail();\n{}\n", BRIDGE.trim()));
    }

    #[test]
    fn truncates_legacy_marker() {
        assert_eq!(
            remove_bridge_blocks("keep\n/* NoiseToggle Broadcast Bridge v4 */\nold"),
            "keep"
        );
    }

    #[test]
    fn rejects_malformed_bridge() {
        assert!(patch_main(b"x", "no markers").is_err());
    }
}
