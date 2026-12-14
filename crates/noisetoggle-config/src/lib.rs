//! Persistent settings, migrations, normalization and application logging.

pub mod ui_state;

use std::cmp::Ordering;
use std::collections::HashSet;
use std::error::Error;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::Local;
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

const DEFAULT_HOTKEY: &str = "Ctrl+Alt+K";
const DEFAULT_BRIDGE_PORT: i32 = 28_473;
const DEFAULT_BROADCAST_BRIDGE_PORT: i32 = 28_474;

/// The original settings file uses a numeric, unrestricted Int32 mode value.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ToggleMode(pub i32);

impl ToggleMode {
    pub const BROADCAST: Self = Self(0);
    pub const KRISP: Self = Self(1);

    pub const fn from_i32(value: i32) -> Self {
        Self(value)
    }

    pub const fn as_i32(self) -> i32 {
        self.0
    }
}

impl fmt::Display for ToggleMode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::BROADCAST => formatter.write_str("Broadcast"),
            Self::KRISP => formatter.write_str("Krisp"),
            Self(value) => value.fmt(formatter),
        }
    }
}

/// A per-game action rule. `ActionText` is computed during serialization.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GameRule {
    pub process_name: String,
    pub broadcast_noise_removal_enabled: bool,
    pub krisp_enabled: bool,
}

impl GameRule {
    pub fn action_text(&self) -> &'static str {
        match (self.broadcast_noise_removal_enabled, self.krisp_enabled) {
            (false, true) => "Broadcast off, Krisp on",
            (true, false) => "Broadcast on, Krisp off",
            (false, false) => "Broadcast off, Krisp off",
            (true, true) => "Broadcast on, Krisp on",
        }
    }
}

impl Default for GameRule {
    fn default() -> Self {
        Self {
            process_name: String::new(),
            broadcast_noise_removal_enabled: false,
            krisp_enabled: true,
        }
    }
}

impl Serialize for GameRule {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut state = serializer.serialize_struct("GameRule", 4)?;
        state.serialize_field("ProcessName", &self.process_name)?;
        state.serialize_field(
            "BroadcastNoiseRemovalEnabled",
            &self.broadcast_noise_removal_enabled,
        )?;
        state.serialize_field("KrispEnabled", &self.krisp_enabled)?;
        state.serialize_field("ActionText", self.action_text())?;
        state.end()
    }
}

#[derive(Deserialize)]
struct GameRuleWire {
    #[serde(rename = "ProcessName", default)]
    process_name: Option<String>,
    #[serde(rename = "BroadcastNoiseRemovalEnabled", default)]
    broadcast_noise_removal_enabled: bool,
    #[serde(rename = "KrispEnabled", default = "default_true")]
    krisp_enabled: bool,
}

impl<'de> Deserialize<'de> for GameRule {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = GameRuleWire::deserialize(deserializer)?;
        Ok(Self {
            process_name: wire.process_name.unwrap_or_default(),
            broadcast_noise_removal_enabled: wire.broadcast_noise_removal_enabled,
            krisp_enabled: wire.krisp_enabled,
        })
    }
}

/// Presentation of the Wave Link HUD. Themes change only how the one HUD
/// window is drawn; behaviour, timing and settings are shared.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub enum HudTheme {
    /// The original HUD, unchanged. Default for new and existing users.
    #[default]
    Classic,
    Modern,
    Minimal,
}

impl HudTheme {
    pub const ALL: [HudTheme; 3] = [HudTheme::Classic, HudTheme::Modern, HudTheme::Minimal];

    pub fn label(self) -> &'static str {
        match self {
            HudTheme::Classic => "Classic",
            HudTheme::Modern => "Modern",
            HudTheme::Minimal => "Minimal",
        }
    }
}

/// Unknown, null or missing values fall back to Classic instead of failing
/// the whole settings file.
fn deserialize_hud_theme<'de, D>(deserializer: D) -> Result<HudTheme, D::Error>
where
    D: Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(match value.as_str().map(str::trim) {
        Some(v) if v.eq_ignore_ascii_case("modern") => HudTheme::Modern,
        Some(v) if v.eq_ignore_ascii_case("minimal") => HudTheme::Minimal,
        _ => HudTheme::Classic,
    })
}

/// Wave Link persistence and user-facing timing/volume limits.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct WaveLinkSettings {
    #[serde(rename = "Enabled")]
    pub enabled: bool,
    #[serde(rename = "CaptureWheel")]
    pub capture_wheel: bool,
    #[serde(rename = "SelectForegroundOnPress")]
    pub select_foreground_on_press: bool,
    #[serde(rename = "OnlyActiveChannels")]
    pub only_active_channels: bool,
    #[serde(rename = "ShowHud")]
    pub show_hud: bool,
    #[serde(rename = "Host")]
    pub host: String,
    #[serde(rename = "Port")]
    pub port: i32,
    #[serde(rename = "Mix")]
    pub mix: String,
    #[serde(rename = "Channels")]
    pub channels: Vec<String>,
    #[serde(rename = "StepPercent")]
    pub step_percent: i32,
    #[serde(rename = "ActivityThreshold")]
    pub activity_threshold: f32,
    #[serde(rename = "ActiveHoldMilliseconds")]
    pub active_hold_milliseconds: i32,
    #[serde(rename = "HudMonitor")]
    pub hud_monitor: i32,
    #[serde(rename = "HudAutoHideMilliseconds")]
    pub hud_auto_hide_milliseconds: i32,
    #[serde(rename = "HudOpacity")]
    pub hud_opacity: f64,
    #[serde(rename = "HudTheme")]
    pub hud_theme: HudTheme,
}

impl Default for WaveLinkSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            capture_wheel: true,
            select_foreground_on_press: true,
            only_active_channels: true,
            show_hud: true,
            host: "localhost".to_owned(),
            port: 8_009,
            mix: "Personal Mix".to_owned(),
            channels: Vec::new(),
            step_percent: 5,
            activity_threshold: 0.003,
            active_hold_milliseconds: 3_500,
            hud_monitor: 2,
            hud_auto_hide_milliseconds: 1_800,
            hud_opacity: 0.86,
            hud_theme: HudTheme::Classic,
        }
    }
}

#[derive(Deserialize)]
struct WaveLinkSettingsWire {
    #[serde(rename = "Enabled", default = "default_true")]
    enabled: bool,
    #[serde(rename = "CaptureWheel", default = "default_true")]
    capture_wheel: bool,
    #[serde(rename = "SelectForegroundOnPress", default = "default_true")]
    select_foreground_on_press: bool,
    #[serde(rename = "OnlyActiveChannels", default = "default_true")]
    only_active_channels: bool,
    #[serde(rename = "ShowHud", default = "default_true")]
    show_hud: bool,
    #[serde(
        rename = "Host",
        default = "default_wavelink_host",
        deserialize_with = "deserialize_string_null_as_empty"
    )]
    host: String,
    #[serde(rename = "Port", default = "default_wavelink_port")]
    port: i32,
    #[serde(
        rename = "Mix",
        default = "default_wavelink_mix",
        deserialize_with = "deserialize_string_null_as_empty"
    )]
    mix: String,
    #[serde(
        rename = "Channels",
        default,
        deserialize_with = "deserialize_nullable_string_vec"
    )]
    channels: Vec<String>,
    #[serde(rename = "StepPercent", default = "default_step_percent")]
    step_percent: i32,
    #[serde(rename = "ActivityThreshold", default = "default_activity_threshold")]
    activity_threshold: f32,
    #[serde(
        rename = "ActiveHoldMilliseconds",
        default = "default_active_hold_milliseconds"
    )]
    active_hold_milliseconds: i32,
    #[serde(rename = "HudMonitor", default = "default_hud_monitor")]
    hud_monitor: i32,
    #[serde(
        rename = "HudAutoHideMilliseconds",
        default = "default_hud_auto_hide_milliseconds"
    )]
    hud_auto_hide_milliseconds: i32,
    #[serde(rename = "HudOpacity", default = "default_hud_opacity")]
    hud_opacity: f64,
    #[serde(
        rename = "HudTheme",
        default,
        deserialize_with = "deserialize_hud_theme"
    )]
    hud_theme: HudTheme,
}

impl<'de> Deserialize<'de> for WaveLinkSettings {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = Option::<WaveLinkSettingsWire>::deserialize(deserializer)?;
        Ok(wire.map(Into::into).unwrap_or_default())
    }
}

impl From<WaveLinkSettingsWire> for WaveLinkSettings {
    fn from(wire: WaveLinkSettingsWire) -> Self {
        Self {
            enabled: wire.enabled,
            capture_wheel: wire.capture_wheel,
            select_foreground_on_press: wire.select_foreground_on_press,
            only_active_channels: wire.only_active_channels,
            show_hud: wire.show_hud,
            host: wire.host,
            port: wire.port,
            mix: wire.mix,
            channels: wire.channels,
            step_percent: wire.step_percent,
            activity_threshold: wire.activity_threshold,
            active_hold_milliseconds: wire.active_hold_milliseconds,
            hud_monitor: wire.hud_monitor,
            hud_auto_hide_milliseconds: wire.hud_auto_hide_milliseconds,
            hud_opacity: wire.hud_opacity,
            hud_theme: wire.hud_theme,
        }
    }
}

impl WaveLinkSettings {
    pub fn normalize(&mut self) {
        self.host = normalized_nonblank(&self.host, "localhost");
        self.port = self.port.clamp(1, 65_535);
        self.mix = normalized_nonblank(&self.mix, "Personal Mix");
        self.channels = self
            .channels
            .iter()
            .filter(|channel| !channel.trim().is_empty())
            .map(|channel| channel.trim().to_owned())
            .take(12)
            .collect();
        self.step_percent = self.step_percent.clamp(1, 25);
        self.activity_threshold = self.activity_threshold.clamp(0.0001, 0.25);
        self.active_hold_milliseconds = self.active_hold_milliseconds.clamp(250, 30_000);
        self.hud_monitor = self.hud_monitor.clamp(1, 16);
        self.hud_auto_hide_milliseconds = self.hud_auto_hide_milliseconds.clamp(500, 10_000);
        self.hud_opacity = self.hud_opacity.clamp(0.65, 0.98);
    }
}

/// Discord screen-share audio routing (Wave Link duplicate removal).
///
/// When `exclude_wave_link` is set or `excluded_apps` is non-empty, NoiseToggle
/// rebuilds a whole-screen share's audio from each application's own stream,
/// leaving out Discord, Wave Link (when set) and the listed processes. Apps
/// routed through Wave Link channels are still captured directly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenShareSettings {
    #[serde(rename = "ExcludeWaveLink", default = "default_true")]
    pub exclude_wave_link: bool,
    #[serde(
        rename = "ExcludedApps",
        default,
        deserialize_with = "deserialize_nullable_string_vec"
    )]
    pub excluded_apps: Vec<String>,
}

impl Default for ScreenShareSettings {
    fn default() -> Self {
        Self {
            exclude_wave_link: true,
            excluded_apps: Vec::new(),
        }
    }
}

impl ScreenShareSettings {
    /// Trims names, drops a trailing ".exe", removes blanks and duplicates
    /// (case-insensitive, first spelling kept) and caps the list at 64.
    pub fn normalize(&mut self) {
        let mut seen = std::collections::HashSet::new();
        self.excluded_apps = self
            .excluded_apps
            .iter()
            .map(|name| {
                let name = name.trim();
                match name.len().checked_sub(4) {
                    Some(cut) if name[cut..].eq_ignore_ascii_case(".exe") => name[..cut].trim(),
                    _ => name,
                }
                .to_owned()
            })
            .filter(|name| !name.is_empty() && seen.insert(name.to_ascii_lowercase()))
            .take(64)
            .collect();
    }
}

fn deserialize_screen_share<'de, D>(deserializer: D) -> Result<ScreenShareSettings, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<ScreenShareSettings>::deserialize(deserializer)?.unwrap_or_default())
}

/// Persistent application settings matching the original PascalCase JSON.
#[derive(Clone, PartialEq, Serialize)]
pub struct AppSettings {
    #[serde(rename = "Hotkey", skip_serializing_if = "Option::is_none")]
    pub hotkey: Option<String>,
    #[serde(rename = "BridgeToken")]
    pub bridge_token: String,
    #[serde(rename = "BridgePort")]
    pub bridge_port: i32,
    #[serde(rename = "BroadcastBridgePort")]
    pub broadcast_bridge_port: i32,
    #[serde(rename = "UseIcueBroadcast")]
    pub use_icue_broadcast: bool,
    #[serde(rename = "LastMode")]
    pub last_mode: ToggleMode,
    #[serde(rename = "StartWithWindows")]
    pub start_with_windows: bool,
    #[serde(rename = "AutoSwitchForGames")]
    pub auto_switch_for_games: bool,
    #[serde(rename = "GameProcesses")]
    pub game_processes: Vec<String>,
    #[serde(rename = "GameRules")]
    pub game_rules: Vec<GameRule>,
    #[serde(rename = "WaveLink")]
    pub wave_link: WaveLinkSettings,
    #[serde(rename = "DiscordScreenShare")]
    pub screen_share: ScreenShareSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            hotkey: Some(DEFAULT_HOTKEY.to_owned()),
            bridge_token: fresh_bridge_token(),
            bridge_port: DEFAULT_BRIDGE_PORT,
            broadcast_bridge_port: DEFAULT_BROADCAST_BRIDGE_PORT,
            use_icue_broadcast: false,
            last_mode: ToggleMode::BROADCAST,
            start_with_windows: false,
            auto_switch_for_games: false,
            game_processes: Vec::new(),
            game_rules: Vec::new(),
            wave_link: WaveLinkSettings::default(),
            screen_share: ScreenShareSettings::default(),
        }
    }
}

#[derive(Deserialize)]
struct AppSettingsWire {
    #[serde(rename = "Hotkey", default = "default_hotkey")]
    hotkey: Option<String>,
    #[serde(
        rename = "BridgeToken",
        default = "fresh_bridge_token",
        deserialize_with = "deserialize_string_null_as_empty"
    )]
    bridge_token: String,
    #[serde(rename = "BridgePort", default = "default_bridge_port")]
    bridge_port: i32,
    #[serde(
        rename = "BroadcastBridgePort",
        default = "default_broadcast_bridge_port"
    )]
    broadcast_bridge_port: i32,
    #[serde(rename = "UseIcueBroadcast", default)]
    use_icue_broadcast: bool,
    #[serde(rename = "LastMode", default)]
    last_mode: ToggleMode,
    #[serde(rename = "StartWithWindows", default)]
    start_with_windows: bool,
    #[serde(rename = "AutoSwitchForGames", default)]
    auto_switch_for_games: bool,
    #[serde(
        rename = "GameProcesses",
        default,
        deserialize_with = "deserialize_nullable_string_vec"
    )]
    game_processes: Vec<String>,
    #[serde(rename = "GameRules", default)]
    game_rules: Vec<GameRule>,
    #[serde(
        rename = "WaveLink",
        default,
        deserialize_with = "deserialize_wave_link"
    )]
    wave_link: WaveLinkSettings,
    #[serde(
        rename = "DiscordScreenShare",
        default,
        deserialize_with = "deserialize_screen_share"
    )]
    screen_share: ScreenShareSettings,
}

impl<'de> Deserialize<'de> for AppSettings {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = Option::<AppSettingsWire>::deserialize(deserializer)?;
        Ok(wire.map(Into::into).unwrap_or_default())
    }
}

impl From<AppSettingsWire> for AppSettings {
    fn from(wire: AppSettingsWire) -> Self {
        Self {
            hotkey: wire.hotkey,
            bridge_token: wire.bridge_token,
            bridge_port: wire.bridge_port,
            broadcast_bridge_port: wire.broadcast_bridge_port,
            use_icue_broadcast: wire.use_icue_broadcast,
            last_mode: wire.last_mode,
            start_with_windows: wire.start_with_windows,
            auto_switch_for_games: wire.auto_switch_for_games,
            game_processes: wire.game_processes,
            game_rules: wire.game_rules,
            wave_link: wire.wave_link,
            screen_share: wire.screen_share,
        }
    }
}

impl AppSettings {
    /// Applies the normalization used by both load and save.
    pub fn normalize(&mut self) {
        self.migrate_game_processes();
        self.normalize_game_rules();
        self.wave_link.normalize();
        self.screen_share.normalize();
    }

    fn repair_loaded(&mut self) {
        if self.bridge_token.trim().is_empty() {
            self.bridge_token = fresh_bridge_token();
        }
        if self.bridge_port <= 0 {
            self.bridge_port = DEFAULT_BRIDGE_PORT;
        }
        if self.broadcast_bridge_port <= 0 {
            self.broadcast_bridge_port = DEFAULT_BROADCAST_BRIDGE_PORT;
        }
        self.normalize();
    }

    fn migrate_game_processes(&mut self) {
        if self.game_processes.is_empty() {
            return;
        }

        let legacy_processes = std::mem::take(&mut self.game_processes);
        for process in legacy_processes {
            let already_present = self
                .game_rules
                .iter()
                .any(|rule| ordinal_ignore_case_eq(&rule.process_name, &process));
            if !already_present {
                self.game_rules.push(GameRule {
                    process_name: process,
                    broadcast_noise_removal_enabled: false,
                    krisp_enabled: true,
                });
            }
        }
    }

    fn normalize_game_rules(&mut self) {
        let original_rules = std::mem::take(&mut self.game_rules);
        let mut seen = HashSet::new();
        let mut normalized = Vec::new();

        for mut rule in original_rules {
            if rule.process_name.trim().is_empty() {
                continue;
            }

            rule.process_name = normalize_process_name(&rule.process_name);
            let comparison_key = ordinal_case_key(&rule.process_name);
            if seen.insert(comparison_key) {
                normalized.push(rule);
            }
        }

        normalized.sort_by(|left, right| {
            ordinal_ignore_case_cmp(&left.process_name, &right.process_name)
        });
        self.game_rules = normalized;
    }
}

impl fmt::Debug for AppSettings {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AppSettings")
            .field("hotkey", &self.hotkey)
            .field("bridge_token", &"<redacted>")
            .field("bridge_port", &self.bridge_port)
            .field("broadcast_bridge_port", &self.broadcast_bridge_port)
            .field("use_icue_broadcast", &self.use_icue_broadcast)
            .field("last_mode", &self.last_mode)
            .field("start_with_windows", &self.start_with_windows)
            .field("auto_switch_for_games", &self.auto_switch_for_games)
            .field("game_processes", &self.game_processes)
            .field("game_rules", &self.game_rules)
            .field("wave_link", &self.wave_link)
            .finish()
    }
}

/// Loading and saving at an injectable settings-file path.
#[derive(Clone, Debug)]
pub struct SettingsStore {
    path: PathBuf,
}

impl SettingsStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> io::Result<AppSettings> {
        self.create_parent_directory()?;

        if !self.path.is_file() {
            let mut settings = AppSettings::default();
            settings.normalize();
            self.write(&settings)?;
            return Ok(settings);
        }

        match self.load_existing() {
            Ok(settings) => Ok(settings),
            Err(_) => self.recover(),
        }
    }

    /// Saves and updates `settings` with the same rule and Wave Link normalization as the original.
    pub fn save(&self, settings: &mut AppSettings) -> io::Result<()> {
        settings.normalize();
        self.write(settings)
    }

    fn load_existing(&self) -> io::Result<AppSettings> {
        let json = read_text_with_bom_detection(&self.path)?;
        let mut settings: AppSettings = serde_json::from_str(&json)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        settings.repair_loaded();
        self.write(&settings)?;
        Ok(settings)
    }

    fn recover(&self) -> io::Result<AppSettings> {
        let backup_path = self.backup_path();
        fs::copy(&self.path, backup_path)?;

        let mut recovered = AppSettings::default();
        recovered.normalize();
        self.write(&recovered)?;
        Ok(recovered)
    }

    fn write(&self, settings: &AppSettings) -> io::Result<()> {
        if !settings.wave_link.activity_threshold.is_finite()
            || !settings.wave_link.hud_opacity.is_finite()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Wave Link floating-point settings must be finite",
            ));
        }

        self.create_parent_directory()?;
        let json = serde_json::to_vec_pretty(settings)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        // Write to a sibling temp file and rename over the target so a crash
        // or power loss mid-write never leaves a truncated settings.json
        // (which `load` would otherwise treat as corrupt and reset).
        let mut temp = self.path.clone().into_os_string();
        temp.push(".tmp");
        let temp = PathBuf::from(temp);
        let result = (|| {
            let mut file = fs::File::create(&temp)?;
            file.write_all(&json)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, &self.path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }

    fn create_parent_directory(&self) -> io::Result<()> {
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        Ok(())
    }

    fn backup_path(&self) -> PathBuf {
        let timestamp = Local::now().format("%Y%m%d-%H%M%S");
        let mut name: OsString = self.path.as_os_str().to_owned();
        name.push(format!(".broken-{timestamp}"));
        PathBuf::from(name)
    }
}

/// Best-effort application logging with an in-process append gate.
#[derive(Clone)]
pub struct AppLog {
    path: PathBuf,
    gate: Arc<Mutex<()>>,
}

impl AppLog {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            gate: Arc::new(Mutex::new(())),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn info(&self, message: &str) {
        self.write("INFO", message, None);
    }

    pub fn error(&self, message: &str, exception: Option<&(dyn Error + 'static)>) {
        self.write("ERROR", message, exception);
    }

    fn write(&self, level: &str, message: &str, exception: Option<&(dyn Error + 'static)>) {
        let _ = (|| -> io::Result<()> {
            if let Some(parent) = self.path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)?;
            }

            let mut line = format!(
                "{} [{level}] {message}",
                Local::now().format("%Y-%m-%d %H:%M:%S %:z")
            );
            if let Some(exception) = exception {
                line.push_str("\r\n");
                line.push_str(&exception.to_string());
            }
            line.push_str("\r\n");

            let _guard = self.gate.lock().unwrap_or_else(|error| error.into_inner());
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)?;
            file.write_all(line.as_bytes())
        })();
    }
}

/// Compares strings with the original one-character, ordinal uppercase behavior.
pub fn ordinal_ignore_case_eq(left: &str, right: &str) -> bool {
    left == right || ordinal_ignore_case_cmp(left, right) == Ordering::Equal
}

/// Compares one-to-one ordinal uppercase keys as UTF-16 code units.
pub fn ordinal_ignore_case_cmp(left: &str, right: &str) -> Ordering {
    ordinal_case_key(left).cmp(&ordinal_case_key(right))
}

/// Applies the original Windows `Path.GetFileName(... .Trim())` and `.exe` behavior.
pub fn normalize_process_name(value: &str) -> String {
    let trimmed = value.trim();
    let file_name = if is_windows_device_or_unc_root(trimmed) {
        ""
    } else {
        strip_windows_drive_prefix(trimmed)
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or_default()
    };

    if file_name
        .get(file_name.len().saturating_sub(4)..)
        .is_some_and(|suffix| ordinal_ignore_case_eq(suffix, ".exe"))
    {
        file_name.to_owned()
    } else {
        format!("{file_name}.exe")
    }
}

fn is_windows_device_or_unc_root(path: &str) -> bool {
    let Some(rest) = path
        .strip_prefix("\\\\")
        .or_else(|| path.strip_prefix("//"))
    else {
        return false;
    };

    let device_unc = rest
        .strip_prefix("?\\")
        .or_else(|| rest.strip_prefix("?/"))
        .and_then(|value| {
            value
                .strip_prefix("UNC\\")
                .or_else(|| value.strip_prefix("UNC/"))
        });

    let components = device_unc
        .unwrap_or(rest)
        .split(['\\', '/'])
        .filter(|component| !component.is_empty())
        .count();
    components <= 2
}

fn strip_windows_drive_prefix(path: &str) -> &str {
    let (prefix_length, remainder) = if let Some(remainder) = path
        .strip_prefix("\\\\?\\")
        .or_else(|| path.strip_prefix("//?/"))
        .or_else(|| path.strip_prefix("\\\\.\\"))
        .or_else(|| path.strip_prefix("//./"))
    {
        (4, remainder)
    } else {
        (0, path)
    };

    let bytes = remainder.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        &path[prefix_length + 2..]
    } else {
        path
    }
}

fn ordinal_case_key(value: &str) -> Vec<u16> {
    value
        .chars()
        .map(ordinal_upper)
        .collect::<String>()
        .encode_utf16()
        .collect()
}

fn ordinal_upper(character: char) -> char {
    let mut uppercase = character.to_uppercase();
    let Some(candidate) = uppercase.next() else {
        return character;
    };
    if uppercase.next().is_some() || character.is_ascii() != candidate.is_ascii() {
        character
    } else {
        candidate
    }
}

fn normalized_nonblank(value: &str, fallback: &str) -> String {
    if value.trim().is_empty() {
        fallback.to_owned()
    } else {
        value.trim().to_owned()
    }
}

/// Read text using the pinned application's BOM detection and replacement decoding.
pub fn read_text_with_bom_detection(path: &Path) -> io::Result<String> {
    let bytes = fs::read(path)?;
    Ok(decode_text_with_replacement(bytes))
}

fn decode_text_with_replacement(bytes: Vec<u8>) -> String {
    if let Some(payload) = bytes.strip_prefix(&[0xff, 0xfe, 0x00, 0x00]) {
        return decode_utf32(payload, true);
    }
    if let Some(payload) = bytes.strip_prefix(&[0x00, 0x00, 0xfe, 0xff]) {
        return decode_utf32(payload, false);
    }
    if let Some(payload) = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        return String::from_utf8_lossy(payload).into_owned();
    }
    if let Some(payload) = bytes.strip_prefix(&[0xff, 0xfe]) {
        return decode_utf16(payload, true);
    }
    if let Some(payload) = bytes.strip_prefix(&[0xfe, 0xff]) {
        return decode_utf16(payload, false);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> String {
    let (chunks, remainder) = bytes.as_chunks::<2>();
    let units = chunks
        .iter()
        .map(|chunk| {
            if little_endian {
                u16::from_le_bytes([chunk[0], chunk[1]])
            } else {
                u16::from_be_bytes([chunk[0], chunk[1]])
            }
        })
        .collect::<Vec<_>>();

    let mut decoded: String = char::decode_utf16(units)
        .map(|result| result.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    if !remainder.is_empty() {
        decoded.push(char::REPLACEMENT_CHARACTER);
    }
    decoded
}

fn decode_utf32(bytes: &[u8], little_endian: bool) -> String {
    let (chunks, remainder) = bytes.as_chunks::<4>();
    let mut decoded = String::new();
    for chunk in chunks {
        let value = if little_endian {
            u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
        } else {
            u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
        };
        decoded.push(char::from_u32(value).unwrap_or(char::REPLACEMENT_CHARACTER));
    }
    if !remainder.is_empty() {
        decoded.push(char::REPLACEMENT_CHARACTER);
    }
    decoded
}

fn fresh_bridge_token() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn default_hotkey() -> Option<String> {
    Some(DEFAULT_HOTKEY.to_owned())
}

const fn default_bridge_port() -> i32 {
    DEFAULT_BRIDGE_PORT
}

const fn default_broadcast_bridge_port() -> i32 {
    DEFAULT_BROADCAST_BRIDGE_PORT
}

const fn default_true() -> bool {
    true
}

fn default_wavelink_host() -> String {
    "localhost".to_owned()
}

const fn default_wavelink_port() -> i32 {
    8_009
}

fn default_wavelink_mix() -> String {
    "Personal Mix".to_owned()
}

const fn default_step_percent() -> i32 {
    5
}

const fn default_activity_threshold() -> f32 {
    0.003
}

const fn default_active_hold_milliseconds() -> i32 {
    3_500
}

const fn default_hud_monitor() -> i32 {
    2
}

const fn default_hud_auto_hide_milliseconds() -> i32 {
    1_800
}

const fn default_hud_opacity() -> f64 {
    0.86
}

fn deserialize_string_null_as_empty<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

fn deserialize_nullable_string_vec<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Vec::<Option<String>>::deserialize(deserializer)?
        .into_iter()
        .map(Option::unwrap_or_default)
        .collect())
}

fn deserialize_wave_link<'de, D>(deserializer: D) -> Result<WaveLinkSettings, D::Error>
where
    D: Deserializer<'de>,
{
    let wire = Option::<WaveLinkSettingsWire>::deserialize(deserializer)?;
    Ok(wire.map(Into::into).unwrap_or_default())
}

#[cfg(test)]
mod hud_theme_tests {
    use super::*;

    fn parse(json: &str) -> WaveLinkSettings {
        serde_json::from_str(json).expect("settings JSON should parse")
    }

    #[test]
    fn missing_hud_theme_defaults_to_classic() {
        assert_eq!(parse("{}").hud_theme, HudTheme::Classic);
        assert_eq!(parse(r#"{"ShowHud":false}"#).hud_theme, HudTheme::Classic);
    }

    #[test]
    fn known_hud_theme_names_parse_case_insensitively() {
        assert_eq!(
            parse(r#"{"HudTheme":"Modern"}"#).hud_theme,
            HudTheme::Modern
        );
        assert_eq!(
            parse(r#"{"HudTheme":"minimal"}"#).hud_theme,
            HudTheme::Minimal
        );
        assert_eq!(
            parse(r#"{"HudTheme":"Classic"}"#).hud_theme,
            HudTheme::Classic
        );
    }

    #[test]
    fn unknown_null_or_non_string_hud_theme_falls_back_to_classic() {
        assert_eq!(
            parse(r#"{"HudTheme":"Pastel"}"#).hud_theme,
            HudTheme::Classic
        );
        assert_eq!(parse(r#"{"HudTheme":null}"#).hud_theme, HudTheme::Classic);
        assert_eq!(parse(r#"{"HudTheme":3}"#).hud_theme, HudTheme::Classic);
    }

    #[test]
    fn hud_theme_round_trips_as_pascal_case_string() {
        let settings = WaveLinkSettings {
            hud_theme: HudTheme::Modern,
            ..WaveLinkSettings::default()
        };
        let json = serde_json::to_string(&settings).expect("settings should serialize");
        assert!(
            json.contains(r#""HudTheme":"Modern""#),
            "serialized settings missing theme: {json}"
        );
        let reparsed: WaveLinkSettings =
            serde_json::from_str(&json).expect("round-trip settings should parse");
        assert_eq!(reparsed.hud_theme, HudTheme::Modern);
    }
}
