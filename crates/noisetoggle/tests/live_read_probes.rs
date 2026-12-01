#![cfg(windows)]

use noisetoggle_config::WaveLinkSettings;
use noisetoggle_integrations::icue::IcueClient;
use noisetoggle_integrations::wave_connect::start_async;
use noisetoggle_platform::audio_devices::active_render_endpoints;
use noisetoggle_platform::com::ComApartment;
use noisetoggle_platform::known_folders::{KnownFolder, locate};
use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;

fn current_thread_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a current-thread tokio runtime must be constructible")
}

/// Read-only: connects to the local Wave Link websocket endpoint via the same
/// LocalAppData port discovery used at runtime, then performs `get_state`.
/// No authentication and no settings mutation are involved.
#[test]
#[ignore = "requires a running local Wave Link instance; read-only get_state"]
fn wave_link_local_get_state_reports_aggregate_counts() {
    let local = locate(KnownFolder::LocalAppData)
        .expect("missing prerequisite: LocalAppData known folder unavailable");
    let settings = WaveLinkSettings {
        host: "127.0.0.1".to_owned(),
        ..Default::default()
    };

    current_thread_runtime().block_on(async move {
        let started = start_async(&settings, &local)
            .await
            .unwrap_or_else(|error| {
                panic!("missing prerequisite: local Wave Link get_state failed: {error}")
            });
        println!(
            "wave-link: mixes_resolved=1 channels_all={}",
            started.all_channels.len()
        );
        started.client.close().await;
    });
}

/// Read-only: runs the pinned QtRO handshake and reads the saved NVIDIA
/// noise-removal state. `get_noise_removal_state` never writes to iCUE.
#[test]
#[ignore = "requires a running local iCUE with the automation SDK pipe; read-only get_noise_removal_state"]
fn icue_local_get_noise_removal_state_reports_saved_state() {
    let roaming = locate(KnownFolder::RoamingAppData)
        .expect("missing prerequisite: RoamingAppData known folder unavailable");

    current_thread_runtime().block_on(async move {
        let client = IcueClient::new(roaming);
        let state = client
            .get_noise_removal_state()
            .await
            .unwrap_or_else(|error| {
                panic!(
                    "missing prerequisite: local iCUE automation SDK get_noise_removal_state failed: {error}"
                )
            });
        println!("icue: noise_removal_state={state:?}");
    });
}

/// Read-only: enumerates active render endpoints on a COM-apartment-initialized
/// thread and reports only Corsair brand presence and aggregate endpoint counts.
/// No endpoint identifies themselves in output; no device state is modified.
#[test]
#[ignore = "requires an active Corsair HS80 MAX render endpoint; read-only enumeration"]
fn hs80_max_active_render_endpoint_detection_reports_corsair_presence() {
    current_thread_runtime().block_on(async {
        let _com = ComApartment::initialize(COINIT_APARTMENTTHREADED)
            .expect("missing prerequisite: COM apartment initialization failed");
        let endpoints = active_render_endpoints()
            .expect("missing prerequisite: active render endpoint enumeration failed");
        let hs80_max_count = endpoints
            .iter()
            .filter(|device| {
                device
                    .friendly_name
                    .to_lowercase()
                    .contains("corsair hs80 max")
            })
            .count();
        assert!(
            hs80_max_count > 0,
            "missing prerequisite: no active Corsair HS80 MAX render endpoint was detected"
        );
        println!(
            "audio: active_render_endpoints={} hs80_max_present=true",
            endpoints.len()
        );
    });
}
