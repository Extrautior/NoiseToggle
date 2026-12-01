#![cfg(windows)]

//! Opt-in, read-only localhost bridge probes. The production settings file
//! is read in place, is never rewritten or copied, and its token is never printed.

use noisetoggle_config::AppSettings;
use noisetoggle_integrations::{broadcast_http::BroadcastHttp, discord::DiscordClient};
use noisetoggle_platform::known_folders::{KnownFolder, locate};

fn existing_settings() -> AppSettings {
    let path = locate(KnownFolder::RoamingAppData)
        .expect("Roaming AppData is unavailable")
        .join("NoiseToggle")
        .join("settings.json");
    let data =
        std::fs::read_to_string(path).expect("existing NoiseToggle settings are unavailable");
    let data = data.trim_start_matches('\u{feff}');
    let raw: serde_json::Value =
        serde_json::from_str(data).expect("the existing settings are not valid JSON");
    assert!(
        raw.get("BridgeToken")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|token| !token.trim().is_empty()),
        "the existing settings do not contain a bridge token"
    );
    serde_json::from_value(raw).expect("the existing settings do not match the NoiseToggle schema")
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("loopback test runtime")
}

#[test]
#[ignore = "requires running Discord with the local NoiseToggle bridge, read-only"]
fn live_discord_get_suppression_mode() {
    let settings = existing_settings();
    let client = DiscordClient::new(settings.bridge_port, settings.bridge_token);
    let mode = runtime()
        .block_on(client.get_suppression_mode())
        .unwrap_or_else(|_| panic!("Discord bridge did not return a verified suppression mode"));
    println!("discord suppression mode: {mode:?}");
}

#[test]
#[ignore = "requires running NVIDIA Broadcast with the local NoiseToggle bridge, read-only"]
fn live_broadcast_get_enabled() {
    let settings = existing_settings();
    let client = BroadcastHttp::new(settings.broadcast_bridge_port, settings.bridge_token);
    let enabled = runtime()
        .block_on(client.read_state())
        .expect("Broadcast bridge did not return a live noise-removal state");
    println!("broadcast microphone noise removal enabled: {enabled}");
}
