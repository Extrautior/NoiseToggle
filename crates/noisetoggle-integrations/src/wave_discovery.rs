use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const LITERAL: &[u8] = b"Successfully started websocket server on port";

pub fn candidate_ports(local_appdata: &Path, configured_port: i32) -> Vec<u16> {
    let mut result = Vec::new();

    if let Some(port) = discover_current_port(local_appdata) {
        result.push(port);
    }

    if configured_port > 0 && configured_port <= 65535 {
        let port = configured_port as u16;
        if !result.contains(&port) {
            result.push(port);
        }
    }

    result
}

fn discover_current_port(local_appdata: &Path) -> Option<u16> {
    let packages = local_appdata.join("Packages");
    if !packages.is_dir() {
        return None;
    }
    discover_in(&packages).ok().flatten()
}

fn discover_in(packages: &Path) -> std::io::Result<Option<u16>> {
    let mut logs: Vec<(PathBuf, SystemTime)> = Vec::new();

    for entry in fs::read_dir(packages)? {
        let entry = entry?;
        let path = entry.path();

        let name = match path.file_name().and_then(|n| n.to_str()) {
            Some(name) => name,
            None => continue,
        };
        if !starts_with_wavelink(name) {
            continue;
        }

        let dir = path.join("LocalState").join("Logs");
        if !dir.is_dir() {
            continue;
        }

        for file in fs::read_dir(dir)? {
            let file = file?;
            let path = file.path();

            let name = match path.file_name().and_then(|n| n.to_str()) {
                Some(name) => name,
                None => continue,
            };
            if !ends_with_log(name) {
                continue;
            }

            let modified = fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .unwrap_or(UNIX_EPOCH);
            logs.push((path, modified));
        }
    }

    logs.sort_by_key(|(_, modified)| std::cmp::Reverse(*modified));

    for (path, _) in logs.into_iter().take(8) {
        if let Some(port) = read_last_server_port(&path) {
            return Ok(Some(port));
        }
    }

    Ok(None)
}

fn starts_with_wavelink(name: &str) -> bool {
    let prefix = b"Elgato.WaveLink_";
    let bytes = name.as_bytes();
    bytes.len() >= prefix.len() && bytes[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn ends_with_log(name: &str) -> bool {
    let suffix = b".log";
    let bytes = name.as_bytes();
    bytes.len() >= suffix.len() && bytes[bytes.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}

fn read_last_server_port(path: &Path) -> Option<u16> {
    let data = fs::read(path).ok()?;
    let mut found = None;
    let mut start = 0usize;
    let mut i = 0usize;

    while i < data.len() {
        let byte = data[i];
        if byte == b'\n' || byte == b'\r' {
            if let Some(port) = scan_line(&data[start..i]) {
                found = Some(port);
            }
            if byte == b'\r' && i + 1 < data.len() && data[i + 1] == b'\n' {
                i += 1;
            }
            start = i + 1;
        }
        i += 1;
    }

    if start < data.len()
        && let Some(port) = scan_line(&data[start..])
    {
        found = Some(port);
    }

    found
}

fn scan_line(line: &[u8]) -> Option<u16> {
    let text = String::from_utf8_lossy(line);
    let bytes = text.as_bytes();
    let mut pos = 0usize;

    while pos + LITERAL.len() <= bytes.len() {
        if bytes[pos..pos + LITERAL.len()].eq_ignore_ascii_case(LITERAL) {
            let mut chars = text[pos + LITERAL.len()..].chars().peekable();
            let mut saw_whitespace = false;

            while let Some(&c) = chars.peek() {
                if c.is_whitespace() {
                    saw_whitespace = true;
                    chars.next();
                } else {
                    break;
                }
            }

            if saw_whitespace {
                let mut digits = String::new();
                while let Some(&c) = chars.peek() {
                    if c.is_ascii_digit() {
                        digits.push(c);
                        chars.next();
                    } else {
                        break;
                    }
                }

                if !digits.is_empty() {
                    return digits.parse::<i32>().ok().and_then(|value| {
                        if value > 0 && value <= 65535 {
                            Some(value as u16)
                        } else {
                            None
                        }
                    });
                }
            }
        }

        pos += 1;
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        root: PathBuf,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "noisetoggle-wave-discovery-{name}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .expect("clock after epoch")
                    .as_nanos()
            ));
            fs::create_dir_all(root.join("Packages")).expect("fixture packages");
            Self { root }
        }

        /// Writes `contents` into a Wave Link package log directory and returns
        /// the local-appdata root to hand to `candidate_ports`.
        fn log(&self, package: &str, file: &str, contents: &str) {
            let logs = self
                .root
                .join("Packages")
                .join(package)
                .join("LocalState")
                .join("Logs");
            fs::create_dir_all(&logs).expect("fixture log directory");
            fs::write(logs.join(file), contents).expect("fixture log");
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn scan_line_matches_the_upstream_literal_case_insensitively() {
        assert_eq!(
            scan_line(b"info: successfully started websocket server on port 51234"),
            Some(51234)
        );
        assert_eq!(
            scan_line(b"Successfully started websocket server on port\t8009."),
            Some(8009)
        );
        assert_eq!(scan_line(b"no port here"), None);
        assert_eq!(
            scan_line(b"Successfully started websocket server on port 70000"),
            None,
            "out-of-range ports are rejected"
        );
    }

    #[test]
    fn discovered_port_precedes_and_dedupes_the_configured_fallback() {
        let fixture = Fixture::new("dedupe");
        fixture.log(
            "Elgato.WaveLink_abc",
            "wavelink.log",
            "Successfully started websocket server on port 51000\n",
        );

        assert_eq!(candidate_ports(&fixture.root, 8009), vec![51000, 8009]);
        assert_eq!(
            candidate_ports(&fixture.root, 51000),
            vec![51000],
            "the configured fallback is not repeated when it was discovered"
        );
        assert_eq!(
            candidate_ports(&fixture.root, 0),
            vec![51000],
            "an unset configured port is omitted"
        );
    }

    #[test]
    fn the_last_server_start_in_the_log_wins() {
        let fixture = Fixture::new("latest");
        fixture.log(
            "Elgato.WaveLink_abc",
            "wavelink.log",
            "Successfully started websocket server on port 40000\n\
             unrelated noise\n\
             Successfully started websocket server on port 41000\n",
        );
        assert_eq!(discover_current_port(&fixture.root), Some(41000));
    }

    #[test]
    fn no_wave_link_packages_or_logs_yields_only_the_configured_port() {
        let fixture = Fixture::new("empty");
        fixture.log(
            "SomeOtherApp_xyz",
            "other.log",
            "Successfully started websocket server on port 1234\n",
        );
        assert_eq!(discover_current_port(&fixture.root), None);
        assert_eq!(candidate_ports(&fixture.root, 8009), vec![8009]);
    }
}
