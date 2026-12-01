use crate::asar_header::{decode_header, encode_header};
use crate::asar_integrity::{block_size, create_integrity};
use serde_json::Value;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// Upper bound for the JSON index read from disk. Real Electron indices are a
/// few hundred kilobytes; anything larger is a corrupt or hostile header.
const MAX_HEADER_BYTES: usize = 64 * 1024 * 1024;
/// Streaming read size for [`file_contains_any`].
const SCAN_CHUNK: usize = 64 * 1024;

pub struct AsarArchive<'a> {
    data: &'a [u8],
    root: Value,
    files_data_offset: usize,
    packed: Vec<Entry>,
}
struct Entry {
    path: String,
    offset: i64,
    size: i64,
    order: usize,
}

fn bad(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}
fn is_true(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Bool(true)))
}

fn collect(dir: &Value, parent: &str, out: &mut Vec<Entry>, order: &mut usize) -> io::Result<()> {
    let files = dir
        .get("files")
        .and_then(Value::as_object)
        .ok_or_else(|| bad("ASAR directory is missing its files index"))?;
    for (name, node) in files {
        let obj = node
            .as_object()
            .ok_or_else(|| bad(format!("ASAR entry {name} has invalid metadata")))?;
        let path = if parent.is_empty() {
            name.clone()
        } else {
            format!("{parent}/{name}")
        };
        if obj.get("files").map(Value::is_object).unwrap_or(false) {
            collect(node, &path, out, order)?;
            continue;
        }
        if is_true(obj.get("unpacked")) || obj.get("link").is_some_and(|link| !link.is_null()) {
            continue;
        }
        let offset_text = obj
            .get("offset")
            .and_then(Value::as_str)
            .ok_or_else(|| bad(format!("ASAR entry {path} is missing its offset")))?;
        if offset_text.is_empty() || !offset_text.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad(format!("ASAR entry {path} has an invalid offset")));
        }
        let offset: i64 = offset_text
            .parse()
            .map_err(|_| bad(format!("ASAR entry {path} has an invalid offset")))?;
        let size = obj
            .get("size")
            .and_then(Value::as_i64)
            .ok_or_else(|| bad(format!("ASAR entry {path} is missing its size")))?;
        out.push(Entry {
            path,
            offset,
            size,
            order: *order,
        });
        *order += 1;
    }
    Ok(())
}

fn node_mut<'a>(root: &'a mut Value, path: &str) -> Option<&'a mut Value> {
    let mut cur = root;
    for comp in path.split('/') {
        let files = cur.get_mut("files")?.as_object_mut()?;
        cur = files.get_mut(comp)?;
    }
    cur.is_object().then_some(cur)
}

/// Reads only the packed ASAR header from an open file.
fn read_archive_header(file: &mut File) -> io::Result<(Value, usize)> {
    let mut head = [0u8; 16];
    file.read_exact(&mut head)?;
    let payload = u32::from_le_bytes(head[8..12].try_into().expect("four-byte payload size"));
    let total = 12usize
        .checked_add(payload as usize)
        .ok_or_else(|| bad("ASAR header size overflow"))?;
    if total > MAX_HEADER_BYTES {
        return Err(bad("ASAR header is unreasonably large"));
    }
    let mut header = vec![0u8; total];
    header[..16].copy_from_slice(&head);
    file.read_exact(&mut header[16..])?;
    decode_header(&header)
}

/// Read-only detection: whether the packed entry at `entry_path` contains any
/// of `needles`.
///
/// Unlike [`AsarArchive::parse`], this never loads the archive payload: it
/// reads the JSON index and then streams only the requested entry in bounded
/// chunks. It is used by the Integrations status page, which must stay cheap
/// even when the archive is large. Writes nothing.
pub fn file_contains_any(path: &Path, entry_path: &str, needles: &[&str]) -> io::Result<bool> {
    let needles: Vec<&[u8]> = needles
        .iter()
        .filter(|needle| !needle.is_empty())
        .map(|needle| needle.as_bytes())
        .collect();
    if needles.is_empty() {
        return Ok(false);
    }
    let longest = needles
        .iter()
        .map(|needle| needle.len())
        .max()
        .expect("at least one needle");

    let mut file = File::open(path)?;
    let (root, files_data_offset) = read_archive_header(&mut file)?;
    let mut packed = Vec::new();
    let mut order = 0usize;
    collect(&root, "", &mut packed, &mut order)?;
    let entry = packed
        .iter()
        .find(|entry| entry.path == entry_path)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("ASAR entry {entry_path} was not found"),
            )
        })?;

    let file_len = file.metadata()?.len();
    let start = files_data_offset
        .checked_add(
            usize::try_from(entry.offset).map_err(|_| bad("ASAR entry offset is invalid"))?,
        )
        .ok_or_else(|| bad("ASAR entry offset overflow"))?;
    let remaining =
        usize::try_from(entry.size).map_err(|_| bad("ASAR entry has an invalid size"))?;
    if (start as u64)
        .checked_add(remaining as u64)
        .is_none_or(|end| end > file_len)
    {
        return Err(bad(format!(
            "ASAR entry {entry_path} points outside the archive"
        )));
    }

    file.seek(SeekFrom::Start(start as u64))?;
    let mut remaining = remaining;
    let mut carry: Vec<u8> = Vec::new();
    let mut buffer = vec![0u8; SCAN_CHUNK];
    while remaining > 0 {
        let want = remaining.min(buffer.len());
        file.read_exact(&mut buffer[..want])?;
        remaining -= want;

        let mut window = Vec::with_capacity(carry.len() + want);
        window.extend_from_slice(&carry);
        window.extend_from_slice(&buffer[..want]);
        if needles.iter().any(|needle| {
            window
                .windows(needle.len())
                .any(|candidate| candidate == *needle)
        }) {
            return Ok(true);
        }
        let keep = (longest - 1).min(window.len());
        carry.clear();
        carry.extend_from_slice(&window[window.len() - keep..]);
    }
    Ok(false)
}

impl<'a> AsarArchive<'a> {
    pub fn parse(data: &'a [u8]) -> io::Result<Self> {
        let (root, files_data_offset) = decode_header(data)?;
        if !root.is_object() {
            return Err(bad("ASAR JSON index is not an object"));
        }
        let mut packed = Vec::new();
        let mut order = 0usize;
        collect(&root, "", &mut packed, &mut order)?;
        let data_len = data.len() as i64;
        for entry in &packed {
            if entry.offset < 0 || entry.size < 0 {
                return Err(bad(format!(
                    "ASAR entry {} has a negative offset or size",
                    entry.path
                )));
            }
            let end = (files_data_offset as i64)
                .checked_add(entry.offset)
                .and_then(|v| v.checked_add(entry.size))
                .ok_or_else(|| {
                    bad(format!(
                        "ASAR entry {} has an overflowing range",
                        entry.path
                    ))
                })?;
            if end > data_len {
                return Err(bad(format!(
                    "ASAR entry {} points outside the archive",
                    entry.path
                )));
            }
        }
        Ok(Self {
            data,
            root,
            files_data_offset,
            packed,
        })
    }

    pub fn read_file(&self, path: &str) -> io::Result<&[u8]> {
        let entry = self.packed.iter().find(|e| e.path == path).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("ASAR entry {path} was not found"),
            )
        })?;
        if entry.size > i64::from(i32::MAX) {
            return Err(bad(format!(
                "ASAR entry {path} is too large to read into memory."
            )));
        }
        let start = self.files_data_offset + entry.offset as usize;
        Ok(&self.data[start..start + entry.size as usize])
    }

    pub fn file_metadata(&self, path: &str) -> Option<&Value> {
        if !self.packed.iter().any(|entry| entry.path == path) {
            return None;
        }
        path.split('/').try_fold(&self.root, |node, component| {
            node.get("files")?.get(component)
        })
    }

    pub fn repack_with_replacement(&self, path: &str, replacement: &[u8]) -> io::Result<Vec<u8>> {
        if !self.packed.iter().any(|e| e.path == path) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("ASAR entry {path} was not found"),
            ));
        }
        let mut root = self.root.clone();
        {
            let node = node_mut(&mut root, path).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("ASAR entry {path} was not found"),
                )
            })?;
            node["size"] = Value::from(replacement.len());
            let bs = block_size(node);
            node["integrity"] = create_integrity(replacement, bs)?;
        }
        let mut ordered: Vec<&Entry> = self.packed.iter().collect();
        ordered.sort_by_key(|e| (e.offset, e.order));
        let mut offset: i64 = 0;
        for entry in &ordered {
            let size = if entry.path == path {
                replacement.len() as i64
            } else {
                entry.size
            };
            {
                let node = node_mut(&mut root, &entry.path).ok_or_else(|| {
                    bad(format!(
                        "ASAR entry {} is missing during repack",
                        entry.path
                    ))
                })?;
                node["offset"] = Value::String(offset.to_string());
            }
            offset = offset
                .checked_add(size)
                .ok_or_else(|| bad("ASAR repack offset overflow"))?;
        }
        let mut output = encode_header(&root)?;
        for entry in &ordered {
            if entry.path == path {
                output.extend_from_slice(replacement);
            } else {
                let start = self.files_data_offset + entry.offset as usize;
                output.extend_from_slice(&self.data[start..start + entry.size as usize]);
            }
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asar_header::encode_header;
    use serde_json::json;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    const MAIN: &str = "build/electron/main.js";

    /// Writes a one-entry archive to a unique temp file and returns its path.
    fn write_archive(tag: &str, main: &[u8]) -> std::path::PathBuf {
        let root = json!({"files": {"build": {"files": {"electron": {"files": {
            "main.js": {"size": main.len(), "offset": "0"}
        }}}}}});
        let mut bytes = encode_header(&root).unwrap();
        bytes.extend_from_slice(main);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "noisetoggle-asar-scan-{}-{nanos}-{tag}",
            std::process::id()
        ));
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn streaming_scan_finds_markers_without_loading_the_archive() {
        let marker = b"/* NoiseToggle Broadcast Bridge BEGIN */";
        let mut content = vec![b'x'; SCAN_CHUNK - 6];
        content.extend_from_slice(marker);
        content.extend_from_slice(&[b'y'; 1024]);
        let path = write_archive("present", &content);

        // The marker straddles the first chunk boundary, so the carry window
        // must join the pieces.
        assert!(
            file_contains_any(&path, MAIN, &["/* NoiseToggle Broadcast Bridge BEGIN */"]).unwrap()
        );
        assert!(
            !file_contains_any(&path, MAIN, &["/* NoiseToggle Broadcast Bridge END */"]).unwrap()
        );
        assert!(!file_contains_any(&path, MAIN, &[""]).unwrap());

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn streaming_scan_rejects_missing_entries_and_truncated_files() {
        let path = write_archive("missing", b"payload");
        assert_eq!(
            file_contains_any(&path, "other.js", &["payload"])
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        fs::remove_file(&path).unwrap();

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let truncated = std::env::temp_dir().join(format!(
            "noisetoggle-asar-scan-truncated-{}-{nanos}",
            std::process::id()
        ));
        fs::write(&truncated, [0u8; 8]).unwrap();
        assert!(file_contains_any(&truncated, MAIN, &["payload"]).is_err());
        fs::remove_file(truncated).unwrap();
    }

    #[test]
    fn roundtrip_replaces_one_file() {
        let root = json!({"files": {
            "a.txt": {"size": 3, "offset": "0", "integrity": {"blockSize": 4194304}},
            "b.txt": {"size": 4, "offset": "3"}
        }});
        let header = encode_header(&root).unwrap();
        let mut archive = header.clone();
        archive.extend_from_slice(b"abcDEFG");
        let parsed = AsarArchive::parse(&archive).unwrap();
        assert_eq!(parsed.read_file("a.txt").unwrap(), &b"abc"[..]);
        let out = parsed.repack_with_replacement("a.txt", b"xy").unwrap();
        let reparsed = AsarArchive::parse(&out).unwrap();
        assert_eq!(reparsed.read_file("a.txt").unwrap(), &b"xy"[..]);
        assert_eq!(reparsed.read_file("b.txt").unwrap(), &b"DEFG"[..]);
    }
}
