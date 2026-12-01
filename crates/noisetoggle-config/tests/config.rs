use std::cmp::Ordering as CmpOrdering;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use noisetoggle_config::{
    AppLog, AppSettings, GameRule, SettingsStore, ToggleMode, normalize_process_name,
    ordinal_ignore_case_cmp, ordinal_ignore_case_eq,
};
use serde_json::{Value, json};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);

        let unique = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should be after the Unix epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "noisetoggle-config-{label}-{}-{timestamp}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("temporary directory should be created");
        Self { path }
    }

    fn settings_path(&self) -> PathBuf {
        self.path.join("settings.json")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write(path: &Path, value: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("fixture parent should exist");
    }
    fs::write(path, value).expect("fixture should be written");
}

fn encode_utf16(units: &[u16], little_endian: bool) -> Vec<u8> {
    units
        .iter()
        .flat_map(|unit| {
            if little_endian {
                unit.to_le_bytes()
            } else {
                unit.to_be_bytes()
            }
        })
        .collect()
}

fn encode_utf32(codepoints: &[u32], little_endian: bool) -> Vec<u8> {
    codepoints
        .iter()
        .flat_map(|codepoint| {
            if little_endian {
                codepoint.to_le_bytes()
            } else {
                codepoint.to_be_bytes()
            }
        })
        .collect()
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).expect("settings should be readable"))
        .expect("settings should contain valid JSON")
}

fn backup_files(directory: &Path) -> Vec<PathBuf> {
    fs::read_dir(directory)
        .expect("fixture directory should be readable")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("settings.json.broken-"))
        })
        .collect()
}

#[test]
fn cfg_first_run_defaults_and_schema_order() {
    let directory = TempDir::new("first-run");
    let store = SettingsStore::new(directory.settings_path());
    let settings = store.load().expect("first run should create settings");

    assert_eq!(settings.hotkey.as_deref(), Some("Ctrl+Alt+K"));
    assert_eq!(settings.bridge_token.len(), 32);
    assert!(
        settings
            .bridge_token
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    );
    assert_eq!(settings.last_mode, ToggleMode::BROADCAST);
    assert!(settings.wave_link.enabled);
    assert_eq!(settings.wave_link.host, "localhost");
    assert_eq!(settings.wave_link.port, 8_009);
    assert_eq!(settings.wave_link.mix, "Personal Mix");
    assert_eq!(settings.wave_link.hud_opacity, 0.86);

    let text = fs::read_to_string(directory.settings_path()).expect("settings should exist");
    let root_names = [
        "\"Hotkey\"",
        "\"BridgeToken\"",
        "\"BridgePort\"",
        "\"BroadcastBridgePort\"",
        "\"UseIcueBroadcast\"",
        "\"LastMode\"",
        "\"StartWithWindows\"",
        "\"AutoSwitchForGames\"",
        "\"GameProcesses\"",
        "\"GameRules\"",
        "\"WaveLink\"",
    ];
    let mut previous = 0;
    for name in root_names {
        let position = text
            .find(name)
            .expect("all root properties should be saved");
        assert!(
            position >= previous,
            "root property order changed at {name}"
        );
        previous = position;
    }
    let wave_link_names = [
        "\"Enabled\"",
        "\"CaptureWheel\"",
        "\"SelectForegroundOnPress\"",
        "\"OnlyActiveChannels\"",
        "\"ShowHud\"",
        "\"Host\"",
        "\"Port\"",
        "\"Mix\"",
        "\"Channels\"",
        "\"StepPercent\"",
        "\"ActivityThreshold\"",
        "\"ActiveHoldMilliseconds\"",
        "\"HudMonitor\"",
        "\"HudAutoHideMilliseconds\"",
        "\"HudOpacity\"",
    ];
    previous = text.find("\"WaveLink\"").expect("WaveLink should be saved");
    for name in wave_link_names {
        let position = text
            .find(name)
            .expect("all Wave Link properties should be saved");
        assert!(
            position >= previous,
            "Wave Link property order changed at {name}"
        );
        previous = position;
    }

    let debug = format!("{settings:?}");
    assert!(!debug.contains(&settings.bridge_token));
    assert!(debug.contains("<redacted>"));
}

#[test]
fn cfg_partial_null_and_missing_values_follow_original_defaults() {
    let directory = TempDir::new("partial");
    let path = directory.settings_path();
    write(
        &path,
        r#"{"Hotkey":null,"BridgeToken":null,"BridgePort":0,"BroadcastBridgePort":-9,"LastMode":42,"WaveLink":null}"#,
    );

    let settings = SettingsStore::new(path.clone())
        .load()
        .expect("partial settings should be repaired");
    assert_eq!(settings.hotkey, None);
    assert_ne!(settings.bridge_token, "");
    assert_eq!(settings.bridge_port, 28_473);
    assert_eq!(settings.broadcast_bridge_port, 28_474);
    assert_eq!(settings.last_mode, ToggleMode(42));
    assert_eq!(settings.wave_link.host, "localhost");
    assert_eq!(settings.wave_link.port, 8_009);

    let saved = fs::read_to_string(path).expect("partial settings should be saved");
    assert!(!saved.contains("\"Hotkey\""), "null Hotkey must be omitted");
    assert!(saved.contains("\"LastMode\": 42"));
}

#[test]
fn cfg_null_root_is_a_recoverable_default_not_a_broken_file() {
    let directory = TempDir::new("null-root");
    let path = directory.settings_path();
    write(&path, "null");

    let settings = SettingsStore::new(path.clone())
        .load()
        .expect("null root should become defaults");
    assert_eq!(settings.hotkey.as_deref(), Some("Ctrl+Alt+K"));
    assert!(backup_files(&directory.path).is_empty());
    assert!(read_json(&path).is_object());
}

#[test]
fn cfg_corrupt_json_backs_up_and_generates_fresh_token() {
    let directory = TempDir::new("corrupt");
    let path = directory.settings_path();
    let broken = "{ definitely not valid JSON";
    write(&path, broken);

    let settings = SettingsStore::new(path.clone())
        .load()
        .expect("corruption should recover with defaults");
    assert_eq!(settings.bridge_token.len(), 32);
    assert!(path.is_file());

    let backups = backup_files(&directory.path);
    assert_eq!(backups.len(), 1);
    assert_eq!(
        fs::read_to_string(&backups[0]).expect("backup should be readable"),
        broken
    );
    let current = fs::read_to_string(&path).expect("recovered settings should be readable");
    assert_ne!(current, broken);
}

#[test]
fn cfg_load_accepts_dotnet_boms_and_saves_utf8_without_bom() {
    let json = r#"{"Hotkey":"Ctrl+B","BridgePort":12345}"#;
    let utf16_units = json.encode_utf16().collect::<Vec<_>>();
    let utf32_codepoints = json.chars().map(u32::from).collect::<Vec<_>>();

    let fixtures = [
        (
            "utf8",
            [[0xef, 0xbb, 0xbf].as_slice(), json.as_bytes()].concat(),
        ),
        (
            "utf16le",
            [
                [0xff, 0xfe].as_slice(),
                encode_utf16(&utf16_units, true).as_slice(),
            ]
            .concat(),
        ),
        (
            "utf16be",
            [
                [0xfe, 0xff].as_slice(),
                encode_utf16(&utf16_units, false).as_slice(),
            ]
            .concat(),
        ),
        (
            "utf32le",
            [
                [0xff, 0xfe, 0x00, 0x00].as_slice(),
                encode_utf32(&utf32_codepoints, true).as_slice(),
            ]
            .concat(),
        ),
        (
            "utf32be",
            [
                [0x00, 0x00, 0xfe, 0xff].as_slice(),
                encode_utf32(&utf32_codepoints, false).as_slice(),
            ]
            .concat(),
        ),
    ];

    for (label, bytes) in fixtures {
        let directory = TempDir::new(label);
        let path = directory.settings_path();
        fs::write(&path, bytes).expect("encoded fixture should be written");

        let settings = SettingsStore::new(path.clone())
            .load()
            .expect("BOM-encoded JSON should load");
        assert_eq!(settings.hotkey.as_deref(), Some("Ctrl+B"), "{label}");
        assert_eq!(settings.bridge_port, 12_345, "{label}");
        assert!(backup_files(&directory.path).is_empty(), "{label}");

        let saved = fs::read(&path).expect("canonical settings should be readable");
        assert!(!saved.starts_with(&[0xef, 0xbb, 0xbf]), "{label}");
        assert!(!saved.starts_with(&[0xff, 0xfe]), "{label}");
        assert!(!saved.starts_with(&[0xfe, 0xff]), "{label}");
        assert!(!saved.starts_with(&[0x00, 0x00, 0xfe, 0xff]), "{label}");
        let text = String::from_utf8(saved).expect("saved settings should be UTF-8");
        assert!(text.contains("\"Hotkey\": \"Ctrl+B\""), "{label}");
    }
}

#[test]
fn cfg_load_replaces_invalid_unicode_like_file_read_all_text() {
    let utf8_directory = TempDir::new("invalid-utf8");
    let utf8_path = utf8_directory.settings_path();
    let mut invalid_utf8 = br#"{"Hotkey":"A"#.to_vec();
    invalid_utf8.push(0x80);
    invalid_utf8.extend_from_slice(br#"B"}"#);
    fs::write(&utf8_path, invalid_utf8).expect("invalid UTF-8 fixture should be written");
    let utf8 = SettingsStore::new(utf8_path)
        .load()
        .expect("invalid UTF-8 should be replaced");
    assert_eq!(utf8.hotkey.as_deref(), Some("A\u{fffd}B"));

    let utf16_directory = TempDir::new("invalid-utf16");
    let utf16_path = utf16_directory.settings_path();
    let mut units = r#"{"Hotkey":"A"#.encode_utf16().collect::<Vec<_>>();
    units.push(0xd800);
    units.extend(r#"B"}"#.encode_utf16());
    let mut invalid_utf16 = vec![0xff, 0xfe];
    invalid_utf16.extend(encode_utf16(&units, true));
    fs::write(&utf16_path, invalid_utf16).expect("invalid UTF-16 fixture should be written");
    let utf16 = SettingsStore::new(utf16_path)
        .load()
        .expect("invalid UTF-16 should be replaced");
    assert_eq!(utf16.hotkey.as_deref(), Some("A\u{fffd}B"));

    let utf32_directory = TempDir::new("invalid-utf32");
    let utf32_path = utf32_directory.settings_path();
    let mut codepoints = r#"{"Hotkey":"A"#.chars().map(u32::from).collect::<Vec<_>>();
    codepoints.push(0x0011_0000);
    codepoints.extend(r#"B"}"#.chars().map(u32::from));
    let mut invalid_utf32 = vec![0xff, 0xfe, 0x00, 0x00];
    invalid_utf32.extend(encode_utf32(&codepoints, true));
    fs::write(&utf32_path, invalid_utf32).expect("invalid UTF-32 fixture should be written");
    let utf32 = SettingsStore::new(utf32_path)
        .load()
        .expect("invalid UTF-32 should be replaced");
    assert_eq!(utf32.hotkey.as_deref(), Some("A\u{fffd}B"));
}

#[test]
fn cfg_null_collections_enter_recovery() {
    for (label, body) in [
        ("null-game-processes", r#"{"GameProcesses":null}"#),
        ("null-game-rules", r#"{"GameRules":null}"#),
        ("null-rule-item", r#"{"GameRules":[null]}"#),
        ("null-channels", r#"{"WaveLink":{"Channels":null}}"#),
    ] {
        let directory = TempDir::new(label);
        let path = directory.settings_path();
        write(&path, body);
        SettingsStore::new(path)
            .load()
            .expect("null collection should recover");
        assert_eq!(
            backup_files(&directory.path).len(),
            1,
            "{label} should produce a broken-file backup"
        );
    }
}

#[test]
fn cfg_legacy_migration_uses_raw_match_and_keeps_existing_flags() {
    let directory = TempDir::new("legacy");
    let path = directory.settings_path();
    write(
        &path,
        &json!({
            "GameProcesses": [
                "game",
                "C:\\Games\\Legacy.EXE",
                "\\\\server\\share\\UNCGame",
                "C:/Tools/Forward"
            ],
            "GameRules": [{
                "ProcessName": "game.exe",
                "BroadcastNoiseRemovalEnabled": true,
                "KrispEnabled": true,
                "ActionText": "ignored input"
            }]
        })
        .to_string(),
    );

    let settings = SettingsStore::new(path.clone())
        .load()
        .expect("legacy settings should migrate");
    assert!(settings.game_processes.is_empty());
    assert_eq!(
        settings
            .game_rules
            .iter()
            .map(|rule| rule.process_name.as_str())
            .collect::<Vec<_>>(),
        ["Forward.exe", "game.exe", "Legacy.EXE", "UNCGame.exe"]
    );
    let game = &settings.game_rules[1];
    assert!(game.broadcast_noise_removal_enabled);
    assert!(game.krisp_enabled);
    assert!(
        settings.game_rules[2..]
            .iter()
            .all(|rule| !rule.broadcast_noise_removal_enabled && rule.krisp_enabled)
    );

    let saved = read_json(&path);
    assert_eq!(saved["GameProcesses"], json!([]));
    assert_eq!(
        saved["GameRules"][1]["ActionText"],
        json!("Broadcast on, Krisp on")
    );
}

#[test]
fn cfg_rule_names_handle_unc_backslashes_dedup_and_sort() {
    assert_eq!(
        normalize_process_name("  C:\\Games\\Alpha.EXE  "),
        "Alpha.EXE"
    );
    assert_eq!(
        normalize_process_name("\\\\server\\share\\Beta"),
        "Beta.exe"
    );
    assert_eq!(normalize_process_name("\\\\server\\share"), ".exe");
    assert_eq!(normalize_process_name("\\\\?\\UNC\\server\\share"), ".exe");
    assert_eq!(normalize_process_name("name:stream"), "name:stream.exe");
    assert_eq!(normalize_process_name("a:b:c"), "b:c.exe");
    assert_eq!(
        normalize_process_name("file.ext:$DATA"),
        "file.ext:$DATA.exe"
    );
    assert_eq!(normalize_process_name("C:game"), "game.exe");
    assert_eq!(normalize_process_name("\\\\?\\C:folder"), ".exe");
    assert_eq!(
        normalize_process_name("\\\\?\\C:folder\\Game.exe"),
        "Game.exe"
    );
    assert!(ordinal_ignore_case_eq("GAME.EXE", "game.exe"));

    let directory = TempDir::new("rule-normalization");
    let path = directory.settings_path();
    write(
        &path,
        &json!({
            "GameRules": [
                {"ProcessName": "  C:\\Games\\Zed.EXE  "},
                {"ProcessName": "alpha"},
                {"ProcessName": "  ALPHA.EXE  "},
                {"ProcessName": "\\\\server\\share\\Beta"},
                {"ProcessName": null},
                {"ProcessName": "   "},
                {"ProcessName": "C:\\Tools\\"}
            ]
        })
        .to_string(),
    );

    let settings = SettingsStore::new(path)
        .load()
        .expect("rules should normalize");
    assert_eq!(
        settings
            .game_rules
            .iter()
            .map(|rule| rule.process_name.as_str())
            .collect::<Vec<_>>(),
        [".exe", "alpha.exe", "Beta.exe", "Zed.EXE"]
    );
}

#[test]
fn cfg_ordinal_ignore_case_matches_dotnet_edge_pairs() {
    let cases = [
        ("ß", "ss", false),
        ("ß", "ẞ", false),
        ("ı", "I", false),
        ("ſ", "s", false),
        ("σ", "ς", true),
        ("K", "K", false),
        ("ø", "Ø", true),
        ("ﬀ", "FF", false),
        ("𐐨", "𐐀", true),
    ];

    for (left, right, expected_equal) in cases {
        assert_eq!(
            ordinal_ignore_case_eq(left, right),
            expected_equal,
            "unexpected OrdinalIgnoreCase result for {left:?} and {right:?}"
        );
    }
}

#[test]
fn cfg_rule_sort_uses_utf16_ordinal_keys() {
    assert_eq!(
        ordinal_ignore_case_cmp("\u{10000}", "\u{e000}"),
        CmpOrdering::Less
    );

    let directory = TempDir::new("utf16-sort");
    let path = directory.settings_path();
    write(
        &path,
        &json!({
            "GameRules": [
                {"ProcessName": "\u{e000}"},
                {"ProcessName": "\u{10000}"},
                {"ProcessName": "σ"},
                {"ProcessName": "ς"},
                {"ProcessName": "ſ"},
                {"ProcessName": "s"}
            ]
        })
        .to_string(),
    );

    let settings = SettingsStore::new(path)
        .load()
        .expect("ordinal edge rules should load");
    assert_eq!(
        settings
            .game_rules
            .iter()
            .map(|rule| rule.process_name.as_str())
            .collect::<Vec<_>>(),
        ["s.exe", "ſ.exe", "σ.exe", "\u{10000}.exe", "\u{e000}.exe"]
    );
}

#[test]
fn cfg_wavelink_clamps_both_ends_and_caps_channels() {
    let low_directory = TempDir::new("wave-low");
    write(
        &low_directory.settings_path(),
        &json!({
            "WaveLink": {
                "Host": "   ",
                "Port": 0,
                "Mix": "\t",
                "StepPercent": 0,
                "ActivityThreshold": -1.0,
                "ActiveHoldMilliseconds": 0,
                "HudMonitor": 0,
                "HudAutoHideMilliseconds": 0,
                "HudOpacity": 0.1
            }
        })
        .to_string(),
    );
    let low = SettingsStore::new(low_directory.settings_path())
        .load()
        .expect("low values should load");
    assert_eq!(low.wave_link.host, "localhost");
    assert_eq!(low.wave_link.port, 1);
    assert_eq!(low.wave_link.mix, "Personal Mix");
    assert_eq!(low.wave_link.step_percent, 1);
    assert_eq!(low.wave_link.activity_threshold, 0.0001);
    assert_eq!(low.wave_link.active_hold_milliseconds, 250);
    assert_eq!(low.wave_link.hud_monitor, 1);
    assert_eq!(low.wave_link.hud_auto_hide_milliseconds, 500);
    assert_eq!(low.wave_link.hud_opacity, 0.65);

    let high_directory = TempDir::new("wave-high");
    let channels = json!([
        null, " one ", "", "two", "two", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12"
    ]);
    write(
        &high_directory.settings_path(),
        &json!({
            "WaveLink": {
                "Host": "  mixer.local  ",
                "Port": 70000,
                "Mix": "  Stream Mix  ",
                "Channels": channels,
                "StepPercent": 99,
                "ActivityThreshold": 99.0,
                "ActiveHoldMilliseconds": 999999,
                "HudMonitor": 99,
                "HudAutoHideMilliseconds": 999999,
                "HudOpacity": 1.0
            }
        })
        .to_string(),
    );
    let high = SettingsStore::new(high_directory.settings_path())
        .load()
        .expect("high values should load");
    assert_eq!(high.wave_link.host, "mixer.local");
    assert_eq!(high.wave_link.port, 65_535);
    assert_eq!(high.wave_link.mix, "Stream Mix");
    assert_eq!(high.wave_link.step_percent, 25);
    assert_eq!(high.wave_link.activity_threshold, 0.25);
    assert_eq!(high.wave_link.active_hold_milliseconds, 30_000);
    assert_eq!(high.wave_link.hud_monitor, 16);
    assert_eq!(high.wave_link.hud_auto_hide_milliseconds, 10_000);
    assert_eq!(high.wave_link.hud_opacity, 0.98);
    assert_eq!(
        high.wave_link.channels,
        [
            "one", "two", "two", "3", "4", "5", "6", "7", "8", "9", "10", "11"
        ]
    );
}

#[test]
fn cfg_numeric_mode_action_text_and_unknown_fields_round_trip() {
    let directory = TempDir::new("schema");
    let path = directory.settings_path();
    write(
        &path,
        r#"{
            "Hotkey": "Alt+K",
            "bridgeport": 1,
            "LastMode": -2147483648,
            "GameRules": [{
                "ProcessName": " Game ",
                "BroadcastNoiseRemovalEnabled": true,
                "KrispEnabled": false,
                "ActionText": "tampered",
                "ExtraRule": 1
            }],
            "UnknownRoot": true
        }"#,
    );

    let settings = SettingsStore::new(path.clone())
        .load()
        .expect("numeric mode and rules should load");
    assert_eq!(settings.last_mode.as_i32(), i32::MIN);
    assert_eq!(settings.game_rules[0].process_name, "Game.exe");
    assert_eq!(
        settings.game_rules[0].action_text(),
        "Broadcast on, Krisp off"
    );

    let saved = fs::read_to_string(path).expect("schema fixture should be saved");
    assert!(saved.contains("\"LastMode\": -2147483648"));
    assert!(saved.contains("\"BridgePort\": 28473"));
    assert!(saved.contains("\"ActionText\": \"Broadcast on, Krisp off\""));
    assert!(!saved.contains("tampered"));
    assert!(!saved.contains("bridgeport"));
    assert!(!saved.contains("UnknownRoot"));
    assert!(!saved.contains("ExtraRule"));

    let rule_names = [
        "\"ProcessName\"",
        "\"BroadcastNoiseRemovalEnabled\"",
        "\"KrispEnabled\"",
        "\"ActionText\"",
    ];
    let mut rule_previous = saved
        .find("\"GameRules\"")
        .expect("GameRules should be saved");
    for name in rule_names {
        let position = saved
            .find(name)
            .expect("all GameRule properties should be saved");
        assert!(
            position >= rule_previous,
            "GameRule property order changed at {name}"
        );
        rule_previous = position;
    }

    assert_eq!(
        serde_json::from_str::<ToggleMode>("2147483647").expect("Int32 max should deserialize"),
        ToggleMode(i32::MAX)
    );
    assert_eq!(
        serde_json::to_string(&ToggleMode(i32::MIN)).expect("Int32 min should serialize"),
        "-2147483648"
    );
}

#[test]
fn cfg_save_normalizes_rules_but_does_not_repair_token_or_bridge_ports() {
    let directory = TempDir::new("save-boundary");
    let path = directory.settings_path();
    let store = SettingsStore::new(path.clone());
    let mut settings = AppSettings::default();
    settings.bridge_token.clear();
    settings.bridge_port = 0;
    settings.broadcast_bridge_port = -1;
    settings.game_processes.push("C:\\Games\\Legacy".to_owned());

    store
        .save(&mut settings)
        .expect("save should write normalized rules");
    assert_eq!(settings.game_rules.len(), 1);
    assert_eq!(settings.game_rules[0].process_name, "Legacy.exe");
    assert!(settings.game_processes.is_empty());

    let saved = read_json(&path);
    assert_eq!(saved["BridgeToken"], json!(""));
    assert_eq!(saved["BridgePort"], json!(0));
    assert_eq!(saved["BroadcastBridgePort"], json!(-1));

    let loaded = store.load().expect("next load should repair fields");
    assert_eq!(loaded.bridge_token.len(), 32);
    assert_eq!(loaded.bridge_port, 28_473);
    assert_eq!(loaded.broadcast_bridge_port, 28_474);
}

#[test]
fn cfg_log_format_exception_and_failure_suppression() {
    let directory = TempDir::new("logging");
    let path = directory.path.join("logs").join("NoiseToggle.log");
    let log = AppLog::new(path.clone());
    log.info("probe");
    let failure = std::io::Error::other("boom");
    log.error("failure", Some(&failure));

    let contents = fs::read_to_string(path).expect("log should exist");
    assert!(contents.contains(" [INFO] probe\r\n"));
    assert!(contents.contains(" [ERROR] failure\r\nboom\r\n"));
    let timestamp = contents.split(' ').next().expect("timestamp should exist");
    assert_eq!(timestamp.len(), 10);
    assert_eq!(&timestamp[4..5], "-");
    assert_eq!(&timestamp[7..8], "-");

    let blocker = directory.path.join("not-a-directory");
    fs::write(&blocker, "block").expect("blocker file should exist");
    let failing = AppLog::new(blocker.join("NoiseToggle.log"));
    failing.info("suppressed");
    failing.error("suppressed", Some(&failure));
}

#[test]
fn cfg_log_concurrent_appends_remain_whole() {
    let directory = TempDir::new("logging-concurrency");
    let path = directory.path.join("NoiseToggle.log");
    let log = Arc::new(AppLog::new(path.clone()));
    let mut workers = Vec::new();

    for worker in 0..8 {
        let log = Arc::clone(&log);
        workers.push(thread::spawn(move || {
            for entry in 0..10 {
                log.info(&format!("worker={worker} entry={entry}"));
            }
        }));
    }
    for worker in workers {
        worker.join().expect("logging worker should finish");
    }

    let contents = fs::read_to_string(path).expect("concurrent log should exist");
    let lines = contents.lines().collect::<Vec<_>>();
    assert_eq!(lines.len(), 80);
    assert!(lines.iter().all(|line| line.contains("worker=")));
}

#[test]
fn cfg_game_rule_action_labels_cover_all_combinations() {
    let cases = [
        (false, true, "Broadcast off, Krisp on"),
        (true, false, "Broadcast on, Krisp off"),
        (false, false, "Broadcast off, Krisp off"),
        (true, true, "Broadcast on, Krisp on"),
    ];
    for (broadcast, krisp, expected) in cases {
        let rule = GameRule {
            process_name: "game.exe".to_owned(),
            broadcast_noise_removal_enabled: broadcast,
            krisp_enabled: krisp,
        };
        assert_eq!(rule.action_text(), expected);
        let value = serde_json::to_value(&rule).expect("rule should serialize");
        assert_eq!(value["ActionText"], expected);
    }
}
#[test]
fn matches_pinned_reference_process_names_and_ordinal_casing() {
    use noisetoggle_config::{normalize_process_name, ordinal_ignore_case_eq};

    let evidence: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/reference-configuration.json"))
            .expect("recorded Windows reference output");
    for example in evidence["normalization"].as_array().unwrap() {
        let input = example["input"].as_str().unwrap();
        assert_eq!(
            normalize_process_name(input),
            example["output"].as_str().unwrap(),
            "normalization of {input:?}"
        );
    }
    for pair in evidence["ordinalIgnoreCase"].as_array().unwrap() {
        let left = pair["left"].as_str().unwrap();
        let right = pair["right"].as_str().unwrap();
        assert_eq!(
            ordinal_ignore_case_eq(left, right),
            pair["equal"].as_bool().unwrap(),
            "ordinal comparison of {left:?} and {right:?}"
        );
    }
}
