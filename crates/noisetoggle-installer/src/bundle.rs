//! Embedded payload (`NTSPKG01`) parsing for the two NoiseToggle installer
//! variants:
//!
//! * combined `NoiseToggle-{v}-x64-Setup.exe` — base NoiseToggle files plus the
//!   exact standalone Clip Studio setup executable as one opaque component;
//! * `NoiseToggle-{v}-x64-Update.exe` — base NoiseToggle files only.
//!
//! The format is byte-for-byte identical to the Clip Studio installer bundle so
//! the packaging scripts share one encoder.

use std::collections::HashSet;
use std::fmt;
use std::path::Path;

use windows::Win32::Foundation::E_FAIL;
use windows::core::{Error, Result};

pub const PAYLOAD_MAGIC: &[u8; 8] = b"NTSPKG01";
pub const PAYLOAD_TRAILER: &[u8; 8] = b"NTSPEND1";
pub const PAYLOAD_VERSION: u16 = 1;
pub const PAYLOAD_HEADER_LEN: usize = 16;
pub const PAYLOAD_ENTRY_HEADER_LEN: usize = 44;
pub const MAX_PAYLOAD_ENTRIES: u32 = 64;
pub const MAX_PAYLOAD_PATH_LEN: u16 = 160;
pub const COMPONENT_BASE: u16 = 1;
pub const COMPONENT_CLIP_STUDIO_SETUP: u16 = 2;

pub const APP_EXE: &str = "NoiseToggle.exe";
pub const NOTICES: &str = "THIRD_PARTY_NOTICES.md";
pub const LICENSE: &str = "LICENSE";
pub const CLIP_STUDIO_EXE: &str = "NoiseToggleClipStudio.exe";

/// Parse `NoiseToggleClipStudio-<semver>-x64-Setup.exe`. The embedded setup's
/// asset name is the single source of truth for the bundled Clip Studio
/// version, so the installer never needs a second metadata entry.
pub fn parse_clip_studio_setup_name(name: &str) -> Option<Version> {
    let rest = name.strip_prefix("NoiseToggleClipStudio-")?;
    let version = rest.strip_suffix("-x64-Setup.exe")?;
    Version::parse(version)
}

/// A semantic version reduced to its numeric `major.minor.patch` triple.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Version {
    major: u64,
    minor: u64,
    patch: u64,
}

impl Version {
    pub fn new(major: u64, minor: u64, patch: u64) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let text = text.strip_prefix('v').unwrap_or(text);
        let base = text.split(['-', '+']).next()?;
        let mut parts = base.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next().unwrap_or("0").parse().ok()?;
        let patch = parts.next().unwrap_or("0").parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self::new(major, minor, patch))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug)]
pub struct PayloadEntry<'a> {
    pub name: String,
    pub component: u16,
    pub data: &'a [u8],
    pub sha256: [u8; 32],
}

#[derive(Debug)]
pub struct ClipStudioComponent<'a> {
    pub name: String,
    pub version: Version,
    pub data: &'a [u8],
    pub sha256: [u8; 32],
}

#[derive(Debug)]
pub struct Package<'a> {
    pub entries: Vec<PayloadEntry<'a>>,
    pub clip_studio: Option<ClipStudioComponent<'a>>,
}

impl<'a> Package<'a> {
    pub fn parse(payload: &'a [u8]) -> Result<Self> {
        let entries = parse_bundle(payload)?;
        validate_manifest(&entries)?;
        let clip_studio = match entries
            .iter()
            .find(|entry| entry.component == COMPONENT_CLIP_STUDIO_SETUP)
        {
            Some(entry) => {
                let version = parse_clip_studio_setup_name(&entry.name).ok_or_else(|| {
                    payload_error(format!(
                        "Embedded Clip Studio setup has an unexpected name: {}",
                        entry.name
                    ))
                })?;
                Some(ClipStudioComponent {
                    name: entry.name.clone(),
                    version,
                    data: entry.data,
                    sha256: entry.sha256,
                })
            }
            None => None,
        };
        Ok(Self {
            entries,
            clip_studio,
        })
    }

    pub fn verify_hashes(&self) -> Result<()> {
        for entry in &self.entries {
            if sha256(entry.data) != entry.sha256 {
                return Err(payload_error(format!(
                    "Payload integrity check failed for {}",
                    entry.name
                )));
            }
        }
        Ok(())
    }

    pub fn has_clip_studio_component(&self) -> bool {
        self.clip_studio.is_some()
    }

    pub fn base_entries(&self) -> impl Iterator<Item = &PayloadEntry<'a>> {
        self.entries
            .iter()
            .filter(|entry| entry.component == COMPONENT_BASE)
    }

    pub fn estimated_size_kib(&self) -> u32 {
        let total: u64 = self
            .entries
            .iter()
            .map(|entry| entry.data.len() as u64)
            .sum();
        u32::try_from(total.div_ceil(1024))
            .unwrap_or(u32::MAX)
            .max(1)
    }
}

fn parse_bundle(payload: &[u8]) -> Result<Vec<PayloadEntry<'_>>> {
    if payload.len() < PAYLOAD_HEADER_LEN + PAYLOAD_TRAILER.len() {
        return Err(payload_error("Embedded installer payload is truncated"));
    }
    if &payload[..PAYLOAD_MAGIC.len()] != PAYLOAD_MAGIC {
        return Err(payload_error(
            "Embedded installer payload has an invalid signature",
        ));
    }

    let version = read_u16(payload, 8)?;
    let reserved = read_u16(payload, 10)?;
    let entry_count = read_u32(payload, 12)?;
    if version != PAYLOAD_VERSION {
        return Err(payload_error(format!(
            "Unsupported installer payload version {version}"
        )));
    }
    if reserved != 0 {
        return Err(payload_error(
            "Installer payload header has unsupported flags",
        ));
    }
    if entry_count == 0 || entry_count > MAX_PAYLOAD_ENTRIES {
        return Err(payload_error(format!(
            "Installer payload has an invalid entry count {entry_count}"
        )));
    }

    let mut cursor = PAYLOAD_HEADER_LEN;
    let mut entries = Vec::with_capacity(entry_count as usize);
    let mut names = HashSet::with_capacity(entry_count as usize);
    for _ in 0..entry_count {
        require_bytes(
            payload,
            cursor,
            PAYLOAD_ENTRY_HEADER_LEN,
            "payload entry header",
        )?;
        let path_len = read_u16(payload, cursor)? as usize;
        let component = read_u16(payload, cursor + 2)?;
        let data_len = read_u64(payload, cursor + 4)?;
        let expected_sha256: [u8; 32] = payload[cursor + 12..cursor + 44]
            .try_into()
            .map_err(|_| payload_error("Payload entry checksum is truncated"))?;
        cursor += PAYLOAD_ENTRY_HEADER_LEN;

        if path_len == 0 || path_len > MAX_PAYLOAD_PATH_LEN as usize {
            return Err(payload_error("Payload entry has an invalid path length"));
        }
        if component != COMPONENT_BASE && component != COMPONENT_CLIP_STUDIO_SETUP {
            return Err(payload_error("Payload entry has an invalid component flag"));
        }
        require_bytes(payload, cursor, path_len, "payload entry path")?;
        let name = std::str::from_utf8(&payload[cursor..cursor + path_len])
            .map_err(|_| payload_error("Payload entry path is not UTF-8"))?
            .to_owned();
        validate_relative_name(&name)?;
        let folded = name.to_ascii_lowercase();
        if !names.insert(folded) {
            return Err(payload_error(format!(
                "Installer payload contains the path {name} more than once"
            )));
        }
        cursor += path_len;

        let data_len = usize::try_from(data_len)
            .map_err(|_| payload_error("Payload entry size does not fit this platform"))?;
        require_bytes(payload, cursor, data_len, "payload entry data")?;
        let data = &payload[cursor..cursor + data_len];
        cursor += data_len;
        entries.push(PayloadEntry {
            name,
            component,
            data,
            sha256: expected_sha256,
        });
    }

    require_bytes(payload, cursor, PAYLOAD_TRAILER.len(), "payload trailer")?;
    if &payload[cursor..cursor + PAYLOAD_TRAILER.len()] != PAYLOAD_TRAILER {
        return Err(payload_error(
            "Embedded installer payload has an invalid trailer",
        ));
    }
    cursor += PAYLOAD_TRAILER.len();
    if cursor != payload.len() {
        return Err(payload_error(
            "Embedded installer payload has trailing data",
        ));
    }

    Ok(entries)
}

fn validate_manifest(entries: &[PayloadEntry<'_>]) -> Result<()> {
    let base: Vec<_> = entries
        .iter()
        .filter(|entry| entry.component == COMPONENT_BASE)
        .collect();
    if base.len() < 2 || !base.iter().any(|entry| entry.name == APP_EXE) {
        return Err(payload_error(
            "Installer payload must contain the base NoiseToggle executable",
        ));
    }
    if !base.iter().any(|entry| entry.name == NOTICES) {
        return Err(payload_error(format!(
            "Installer payload is missing {NOTICES}"
        )));
    }
    if base
        .iter()
        .any(|entry| entry.name == CLIP_STUDIO_EXE || entry.name.starts_with("media/"))
    {
        return Err(payload_error(
            "NoiseToggle payload must not bundle the legacy Clip Studio files or media runtime",
        ));
    }

    let clip: Vec<_> = entries
        .iter()
        .filter(|entry| entry.component == COMPONENT_CLIP_STUDIO_SETUP)
        .collect();
    if clip.len() > 1 {
        return Err(payload_error(
            "Installer payload contains more than one Clip Studio setup component",
        ));
    }
    Ok(())
}

pub fn validate_relative_name(name: &str) -> Result<()> {
    if name.len() > MAX_PAYLOAD_PATH_LEN as usize
        || name.starts_with('/')
        || name.ends_with('/')
        || name.contains('\\')
        || name.contains(':')
        || name.contains('\0')
    {
        return Err(payload_error(format!("Unsafe payload path: {name}")));
    }
    for segment in name.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.starts_with('.')
            || !segment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
        {
            return Err(payload_error(format!("Unsafe payload path: {name}")));
        }
    }
    Ok(())
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};

    Sha256::digest(data).into()
}

pub fn parse_hex_sha256(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut value = [0_u8; 32];
    for (index, byte) in value.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(value)
}

pub fn file_sha256(path: &Path) -> Option<[u8; 32]> {
    std::fs::read(path).ok().map(|data| sha256(&data))
}

fn payload_error(message: impl Into<String>) -> Error {
    Error::new(E_FAIL, message.into())
}

fn require_bytes(payload: &[u8], offset: usize, length: usize, field: &str) -> Result<()> {
    let end = offset
        .checked_add(length)
        .ok_or_else(|| payload_error(format!("{field} offset overflows")))?;
    if end > payload.len() {
        return Err(payload_error(format!("{field} is truncated")));
    }
    Ok(())
}

fn read_u16(payload: &[u8], offset: usize) -> Result<u16> {
    require_bytes(payload, offset, 2, "payload header")?;
    Ok(u16::from_le_bytes([payload[offset], payload[offset + 1]]))
}

fn read_u32(payload: &[u8], offset: usize) -> Result<u32> {
    require_bytes(payload, offset, 4, "payload header")?;
    Ok(u32::from_le_bytes(
        payload[offset..offset + 4].try_into().unwrap(),
    ))
}

fn read_u64(payload: &[u8], offset: usize) -> Result<u64> {
    require_bytes(payload, offset, 8, "payload header")?;
    Ok(u64::from_le_bytes(
        payload[offset..offset + 8].try_into().unwrap(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(entries: &[(&str, u16, &[u8])]) -> Vec<u8> {
        let mut output = Vec::new();
        output.extend_from_slice(PAYLOAD_MAGIC);
        output.extend_from_slice(&PAYLOAD_VERSION.to_le_bytes());
        output.extend_from_slice(&0_u16.to_le_bytes());
        output.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for (name, component, data) in entries {
            output.extend_from_slice(&(name.len() as u16).to_le_bytes());
            output.extend_from_slice(&component.to_le_bytes());
            output.extend_from_slice(&(data.len() as u64).to_le_bytes());
            output.extend_from_slice(&sha256(data));
            output.extend_from_slice(name.as_bytes());
            output.extend_from_slice(data);
        }
        output.extend_from_slice(PAYLOAD_TRAILER);
        output
    }

    const CLIP_NAME: &str = "NoiseToggleClipStudio-1.0.0-x64-Setup.exe";

    fn base_entries(app: &'static [u8]) -> Vec<(&'static str, u16, &'static [u8])> {
        vec![
            (APP_EXE, COMPONENT_BASE, app),
            (NOTICES, COMPONENT_BASE, b"# notices"),
            (LICENSE, COMPONENT_BASE, b"MIT"),
        ]
    }

    #[test]
    fn parses_update_and_combined_payloads() {
        let update = encode(&base_entries(b"noise toggle"));
        let package = Package::parse(&update).unwrap();
        package.verify_hashes().unwrap();
        assert!(!package.has_clip_studio_component());

        let mut entries = base_entries(b"noise toggle");
        entries.push((CLIP_NAME, COMPONENT_CLIP_STUDIO_SETUP, b"clip setup"));
        let combined = encode(&entries);
        let package = Package::parse(&combined).unwrap();
        package.verify_hashes().unwrap();
        assert!(package.has_clip_studio_component());
        assert_eq!(
            package.clip_studio.as_ref().unwrap().version,
            Version::new(1, 0, 0)
        );
    }

    #[test]
    fn parses_the_embedded_setup_name() {
        assert_eq!(
            parse_clip_studio_setup_name("NoiseToggleClipStudio-1.2.3-x64-Setup.exe"),
            Some(Version::new(1, 2, 3))
        );
        assert_eq!(
            parse_clip_studio_setup_name("NoiseToggleClipStudio-1.0.0-x64.exe"),
            None
        );
        assert_eq!(
            parse_clip_studio_setup_name("Other-1.0.0-x64-Setup.exe"),
            None
        );
    }

    #[test]
    fn rejects_missing_base_duplicate_and_media_entries() {
        let no_app = encode(&[
            (NOTICES, COMPONENT_BASE, b"n"),
            (LICENSE, COMPONENT_BASE, b"MIT"),
        ]);
        assert!(Package::parse(&no_app).is_err());

        let mut entries = base_entries(b"app");
        entries.push(("noisetoggle.exe", COMPONENT_BASE, b"other"));
        assert!(Package::parse(&encode(&entries)).is_err());

        let mut entries = base_entries(b"app");
        entries.push(("media/ffmpeg.exe", COMPONENT_BASE, b"ffmpeg"));
        assert!(Package::parse(&encode(&entries)).is_err());

        let mut entries = base_entries(b"app");
        entries.push(("NoiseToggleClipStudio.exe", COMPONENT_BASE, b"legacy"));
        assert!(Package::parse(&encode(&entries)).is_err());
    }

    #[test]
    fn rejects_multiple_or_misnamed_clip_components() {
        let mut entries = base_entries(b"app");
        entries.push((CLIP_NAME, COMPONENT_CLIP_STUDIO_SETUP, b"one"));
        entries.push((
            "NoiseToggleClipStudio-1.0.1-x64-Setup.exe",
            COMPONENT_CLIP_STUDIO_SETUP,
            b"two",
        ));
        assert!(Package::parse(&encode(&entries)).is_err());

        let mut entries = base_entries(b"app");
        entries.push(("clip-setup.exe", COMPONENT_CLIP_STUDIO_SETUP, b"one"));
        assert!(Package::parse(&encode(&entries)).is_err());
    }

    #[test]
    fn rejects_a_modified_file() {
        let mut payload = encode(&base_entries(b"original payload"));
        let offset = payload
            .windows(b"original payload".len())
            .position(|window| window == b"original payload")
            .unwrap();
        payload[offset] = b'O';
        let package = Package::parse(&payload).unwrap();
        assert!(package.verify_hashes().is_err());
    }

    #[test]
    fn version_parsing_and_ordering() {
        assert_eq!(Version::parse("1.0.0"), Some(Version::new(1, 0, 0)));
        assert_eq!(Version::parse("v1.2"), Some(Version::new(1, 2, 0)));
        assert!(Version::new(1, 0, 1) > Version::new(1, 0, 0));
    }
}
