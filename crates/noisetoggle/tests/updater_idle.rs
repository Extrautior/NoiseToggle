#![cfg(windows)]

//! Ignored 60-second idle-cost measurement for the updater controller.
//!
//! The worker sleeps on a condvar with a timeout; with the first check an hour
//! away it must consume no measurable CPU. Run manually:
//!
//! ```text
//! cargo test -p noisetoggle --test updater_idle -- --ignored --nocapture
//! ```
//!
//! The test never starts the application, never reads the real profile and
//! never touches the HKCU Run value; it starts one controller in a temporary
//! state directory.

use std::time::Duration;

use app_update::{Preferences, Schedule, UpdateController, UpdaterConfig};
use semver::Version;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

fn process_cpu_time() -> u64 {
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
        .expect("GetProcessTimes");
    }
    let to_u64 =
        |value: FILETIME| ((value.dwHighDateTime as u64) << 32) | value.dwLowDateTime as u64;
    to_u64(kernel) + to_u64(user)
}

#[test]
#[ignore = "60 s idle measurement; run with --ignored --nocapture"]
fn updater_adds_no_periodic_wakeups_over_sixty_seconds() {
    let state_dir =
        std::env::temp_dir().join(format!("noisetoggle-w4a-idle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state_dir);
    let config = UpdaterConfig {
        app_id: "noisetoggle",
        app_name: "NoiseToggle",
        owner: "Extrautior",
        repo: "NoiseToggle",
        current_version: Version::parse(env!("CARGO_PKG_VERSION")).unwrap(),
        public_key_b64: noisetoggle::update_key::UPDATE_PUBLIC_KEY_B64,
        update_asset: noisetoggle::updater::update_asset,
        state_dir: state_dir.clone(),
    };
    // First check an hour away: the worker must only sleep.
    let schedule = Schedule {
        initial_delay: Duration::from_secs(3600),
        min_interval_since_last_check: Duration::from_secs(3600),
        periodic_interval: Duration::from_secs(24 * 3600),
    };
    let mut controller = UpdateController::start(config, Preferences::default(), schedule, None)
        .expect("start the update controller");

    let before = process_cpu_time();
    std::thread::sleep(Duration::from_secs(60));
    let after = process_cpu_time();
    controller.shutdown();
    let _ = std::fs::remove_dir_all(&state_dir);

    // GetProcessTimes is in 100 ns units; 250 ms allows for the test process's
    // own compiler/allocator noise while still catching any periodic timer.
    let delta_100ns = after.saturating_sub(before);
    let delta_ms = delta_100ns as f64 / 10_000.0;
    eprintln!("updater idle: process CPU over 60 s = {delta_ms:.2} ms");
    assert!(
        delta_ms < 250.0,
        "the updater worker used {delta_ms:.2} ms of CPU while idle"
    );
}
