//! Port of the pinned NoiseToggle `BridgeInstaller.cs` (v0.1.19).
//!
//! Installs the BetterDiscord bridge plugin and the Vencord patcher bridge.
//! Behaviour mirrors the original: directory/file-name conventions under the
//! Roaming `AppData` directory, Windows newline handling, marker trimming,
//! stale-block cleanup, write-once backup, and status strings.
//!
//! The two bridge payloads are exact copies extracted from the built original;
//! they are compiled in with `include_str!` and never duplicated in source.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use noisetoggle_config::read_text_with_bom_detection;

const PLUGIN_FILE_NAME: &str = "NoiseToggleBridge.plugin.js";
const VENCORD_PATCHER_FILE_NAME: &str = "patcher.js";
const VENCORD_BACKUP_SUFFIX: &str = ".noisetoggle.bak";

const VENCORD_BEGIN_MARKER: &str = "/* NoiseToggleBridge BEGIN */";
const VENCORD_END_MARKER: &str = "/* NoiseToggleBridge END */";

const BETTERDISCORD_PAYLOAD: &str = include_str!("discord_payloads/betterdiscord.js");
const VENCORD_PAYLOAD: &str = include_str!("discord_payloads/vencord.js");

/// Windows line terminator, matching `Environment.NewLine` on the target OS.
const WINDOWS_NEWLINE: &str = "\r\n";

const NOT_FOUND_STATUS: &str =
    "No Vencord or BetterDiscord install was found. Install Vencord, then run this again.";

/// Read-only state of the Vencord patcher (`patcher.js`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VencordBridgeState {
    /// Vencord is not installed (no `patcher.js`).
    NoPatcher,
    /// `patcher.js` exists but could not be read.
    Unreadable,
    /// Vencord is installed but the NoiseToggle bridge is not in the patcher.
    NotPatched,
    /// The NoiseToggle bridge block is present and current.
    Current,
}

pub struct DiscordInstaller {
    roaming_appdata: PathBuf,
}

impl DiscordInstaller {
    pub fn new(roaming_appdata: PathBuf) -> Self {
        Self { roaming_appdata }
    }

    fn plugin_directory(&self) -> PathBuf {
        self.roaming_appdata.join("BetterDiscord").join("plugins")
    }

    fn plugin_path(&self) -> PathBuf {
        self.plugin_directory().join(PLUGIN_FILE_NAME)
    }

    fn vencord_patcher_path(&self) -> PathBuf {
        self.roaming_appdata
            .join("Vencord")
            .join("dist")
            .join(VENCORD_PATCHER_FILE_NAME)
    }

    pub fn install(&self) -> io::Result<String> {
        let mut installed: Vec<&str> = Vec::new();
        if self.install_better_discord_plugin()? {
            installed.push("BetterDiscord");
        }
        if self.install_vencord_bridge()? {
            installed.push("Vencord");
        }
        if installed.is_empty() {
            Ok(NOT_FOUND_STATUS.to_string())
        } else {
            Ok(format!(
                "Installed bridge for {}. Restart Discord.",
                installed.join(" and ")
            ))
        }
    }

    pub fn has_install_target(&self) -> bool {
        self.better_discord_target_exists() || self.vencord_target_exists()
    }

    /// Read-only: the BetterDiscord plugin directory exists.
    pub fn better_discord_target_exists(&self) -> bool {
        self.plugin_directory().is_dir()
    }

    /// Read-only: the NoiseToggle BetterDiscord plugin file is present.
    pub fn better_discord_bridge_installed(&self) -> bool {
        self.plugin_path().is_file()
    }

    /// Read-only: Vencord's `patcher.js` exists.
    pub fn vencord_target_exists(&self) -> bool {
        self.vencord_patcher_path().is_file()
    }

    /// Read-only Vencord bridge detection; never writes to the patcher.
    pub fn vencord_bridge_state(&self) -> VencordBridgeState {
        let patcher_path = self.vencord_patcher_path();
        if !patcher_path.is_file() {
            return VencordBridgeState::NoPatcher;
        }
        match read_text_with_bom_detection(&patcher_path) {
            Ok(existing) if is_current_vencord_bridge(&existing) => VencordBridgeState::Current,
            Ok(_) => VencordBridgeState::NotPatched,
            Err(_) => VencordBridgeState::Unreadable,
        }
    }

    pub fn is_vencord_bridge_current(&self) -> bool {
        self.vencord_bridge_state() == VencordBridgeState::Current
    }

    pub fn install_vencord_bridge(&self) -> io::Result<bool> {
        let patcher_path = self.vencord_patcher_path();
        if !patcher_path.is_file() {
            return Ok(false);
        }

        let existing = read_text_with_bom_detection(&patcher_path)?;
        if is_current_vencord_bridge(&existing) {
            return Ok(true);
        }

        let cleaned = remove_bridge_blocks(&existing);
        let clean = cleaned.trim_end();
        let updated = format!(
            "{}{}{}{}{}",
            clean,
            WINDOWS_NEWLINE,
            WINDOWS_NEWLINE,
            VENCORD_PAYLOAD.trim(),
            WINDOWS_NEWLINE
        );
        if updated == existing {
            return Ok(true);
        }

        let backup_path = backup_path_for(&patcher_path);
        if !backup_path.exists() {
            fs::write(&backup_path, format!("{}{}", clean, WINDOWS_NEWLINE))?;
        }

        fs::write(&patcher_path, updated)?;
        Ok(true)
    }

    fn install_better_discord_plugin(&self) -> io::Result<bool> {
        let plugin_directory = self.plugin_directory();
        if !plugin_directory.is_dir() {
            return Ok(false);
        }
        fs::write(self.plugin_path(), BETTERDISCORD_PAYLOAD)?;
        Ok(true)
    }
}

fn backup_path_for(patcher_path: &Path) -> PathBuf {
    let mut os = patcher_path.as_os_str().to_os_string();
    os.push(VENCORD_BACKUP_SUFFIX);
    PathBuf::from(os)
}

fn is_current_vencord_bridge(existing: &str) -> bool {
    if count_occurrences(existing, VENCORD_BEGIN_MARKER) != 1 {
        return false;
    }
    if count_occurrences(existing, VENCORD_END_MARKER) != 1 {
        return false;
    }
    let block = match extract_bridge_block(existing) {
        Some(block) => block,
        None => return false,
    };
    normalize_line_endings(&block) == normalize_line_endings(VENCORD_PAYLOAD.trim())
}

fn extract_bridge_block(source: &str) -> Option<String> {
    let begin = source.find(VENCORD_BEGIN_MARKER)?;
    let search_start = begin + VENCORD_BEGIN_MARKER.len();
    let end = source[search_start..]
        .find(VENCORD_END_MARKER)
        .map(|offset| search_start + offset)?;
    let trimmed = source[begin..end + VENCORD_END_MARKER.len()].trim();
    Some(trimmed.to_string())
}

fn remove_bridge_blocks(source: &str) -> String {
    let mut result = source.to_string();
    loop {
        let begin = match result.find(VENCORD_BEGIN_MARKER) {
            Some(begin) => begin,
            None => return result,
        };
        let search_start = begin + VENCORD_BEGIN_MARKER.len();
        let end = result[search_start..]
            .find(VENCORD_END_MARKER)
            .map(|offset| search_start + offset);
        result = match end {
            Some(end) => {
                let after_end = end + VENCORD_END_MARKER.len();
                format!("{}{}", &result[..begin], &result[after_end..])
            }
            None => result[..begin].to_string(),
        };
    }
}

fn count_occurrences(source: &str, value: &str) -> usize {
    let mut count = 0;
    let mut start = 0;
    while let Some(offset) = source[start..].find(value) {
        count += 1;
        start += offset + value.len();
    }
    count
}

fn normalize_line_endings(value: &str) -> String {
    value.replace("\r\n", "\n").replace('\r', "\n")
}

#[cfg(test)]
mod tests {
    use super::{
        BETTERDISCORD_PAYLOAD, DiscordInstaller, NOT_FOUND_STATUS, VENCORD_BEGIN_MARKER,
        VENCORD_END_MARKER, VENCORD_PAYLOAD, VencordBridgeState,
    };
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static SCRATCH_COUNTER: AtomicU64 = AtomicU64::new(0);

    /// Disposable scratch directory rooted under the OS temp directory.
    /// Never touches the real Roaming profile.
    struct ScratchDir {
        path: PathBuf,
    }

    impl ScratchDir {
        fn new() -> Self {
            let base = std::env::temp_dir();
            loop {
                let counter = SCRATCH_COUNTER.fetch_add(1, Ordering::Relaxed);
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|duration| duration.as_nanos())
                    .unwrap_or(0);
                let candidate = base.join(format!(
                    "noisetoggle-installer-{}-{}-{}",
                    std::process::id(),
                    counter,
                    nanos
                ));
                match fs::create_dir(&candidate) {
                    Ok(()) => return Self { path: candidate },
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("failed to create scratch directory: {error}"),
                }
            }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn new_installer(scratch: &ScratchDir) -> DiscordInstaller {
        DiscordInstaller::new(scratch.path().to_path_buf())
    }

    #[test]
    fn install_without_integrations_reports_not_found() {
        let scratch = ScratchDir::new();
        let status = new_installer(&scratch).install().unwrap();
        assert_eq!(status, NOT_FOUND_STATUS);
    }

    #[test]
    fn install_writes_betterdiscord_plugin_only() {
        let scratch = ScratchDir::new();
        fs::create_dir_all(scratch.path().join("BetterDiscord").join("plugins")).unwrap();

        let installer = new_installer(&scratch);
        let status = installer.install().unwrap();

        assert_eq!(
            status,
            "Installed bridge for BetterDiscord. Restart Discord."
        );
        assert_eq!(
            fs::read_to_string(installer.plugin_path()).unwrap(),
            BETTERDISCORD_PAYLOAD
        );
    }

    #[test]
    fn install_patches_vencord_and_creates_backup() {
        let scratch = ScratchDir::new();
        let dist = scratch.path().join("Vencord").join("dist");
        fs::create_dir_all(&dist).unwrap();
        let patcher = dist.join("patcher.js");
        fs::write(&patcher, "console.log('hello');\r\n").unwrap();

        let installer = new_installer(&scratch);
        let status = installer.install().unwrap();

        assert_eq!(status, "Installed bridge for Vencord. Restart Discord.");
        assert!(installer.is_vencord_bridge_current());

        let backup = dist.join("patcher.js.noisetoggle.bak");
        assert_eq!(
            fs::read_to_string(backup).unwrap(),
            "console.log('hello');\r\n"
        );

        let patched = fs::read_to_string(&patcher).unwrap();
        assert!(patched.contains(VENCORD_PAYLOAD.trim()));
    }

    #[test]
    fn install_reports_both_integrations() {
        let scratch = ScratchDir::new();
        fs::create_dir_all(scratch.path().join("BetterDiscord").join("plugins")).unwrap();
        let dist = scratch.path().join("Vencord").join("dist");
        fs::create_dir_all(&dist).unwrap();
        fs::write(dist.join("patcher.js"), "console.log('hello');\r\n").unwrap();

        let status = new_installer(&scratch).install().unwrap();

        assert_eq!(
            status,
            "Installed bridge for BetterDiscord and Vencord. Restart Discord."
        );
    }

    #[test]
    fn existing_backup_is_write_once() {
        let scratch = ScratchDir::new();
        let dist = scratch.path().join("Vencord").join("dist");
        fs::create_dir_all(&dist).unwrap();
        let patcher = dist.join("patcher.js");
        let stale = format!(
            "header line\n{}\nstale bridge body\n{}\ntrailer line\n",
            VENCORD_BEGIN_MARKER, VENCORD_END_MARKER
        );
        fs::write(&patcher, &stale).unwrap();

        let backup = dist.join("patcher.js.noisetoggle.bak");
        fs::write(&backup, "sentinel").unwrap();

        let installer = new_installer(&scratch);
        assert!(installer.install_vencord_bridge().unwrap());
        assert!(installer.is_vencord_bridge_current());
        assert_eq!(fs::read_to_string(&backup).unwrap(), "sentinel");
    }

    #[test]
    fn installation_rewrites_a_bom_prefixed_patcher_and_backup_as_utf8() {
        const PATCHER: &str = "const fixture = 'é';";
        let scratch = ScratchDir::new();
        let dist = scratch.path().join("Vencord").join("dist");
        fs::create_dir_all(&dist).unwrap();
        let patcher = dist.join("patcher.js");
        let backup = dist.join("patcher.js.noisetoggle.bak");
        let installer = new_installer(&scratch);

        for bytes in [
            [b"\xef\xbb\xbf".as_slice(), PATCHER.as_bytes()].concat(),
            [0xff, 0xfe]
                .into_iter()
                .chain(PATCHER.encode_utf16().flat_map(u16::to_le_bytes))
                .collect(),
        ] {
            fs::write(&patcher, bytes).unwrap();
            assert!(installer.install_vencord_bridge().unwrap());
            assert!(installer.is_vencord_bridge_current());
            assert_eq!(
                fs::read_to_string(&backup).unwrap(),
                format!("{PATCHER}\r\n")
            );
            let patched = fs::read_to_string(&patcher).unwrap();
            assert!(patched.starts_with(PATCHER));
            fs::remove_file(&backup).unwrap();
        }
    }

    #[test]
    fn vencord_current_is_false_without_patcher() {
        let scratch = ScratchDir::new();
        let installer = new_installer(&scratch);
        assert!(!installer.is_vencord_bridge_current());
        assert_eq!(
            installer.vencord_bridge_state(),
            VencordBridgeState::NoPatcher
        );
        assert!(!installer.has_install_target());
    }

    #[test]
    fn read_only_detection_distinguishes_installed_targets_from_the_bridge() {
        let scratch = ScratchDir::new();
        let dist = scratch.path().join("Vencord").join("dist");
        fs::create_dir_all(&dist).unwrap();
        let patcher = dist.join("patcher.js");
        fs::write(&patcher, "console.log('hello');\r\n").unwrap();
        let installer = new_installer(&scratch);

        assert!(installer.vencord_target_exists());
        assert!(installer.has_install_target());
        assert_eq!(
            installer.vencord_bridge_state(),
            VencordBridgeState::NotPatched
        );
        assert!(!installer.better_discord_target_exists());
        assert!(!installer.better_discord_bridge_installed());

        fs::create_dir_all(scratch.path().join("BetterDiscord").join("plugins")).unwrap();
        assert!(installer.better_discord_target_exists());
        assert!(!installer.better_discord_bridge_installed());

        installer.install().unwrap();
        assert!(installer.better_discord_bridge_installed());
        assert_eq!(
            installer.vencord_bridge_state(),
            VencordBridgeState::Current
        );
    }
}
