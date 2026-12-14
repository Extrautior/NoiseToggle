//! Keeps Discord screen-share audio free of Wave Link's duplicate.
//!
//! While routing is wanted (Settings: exclude Wave Link while Wave Link runs,
//! or any app excluded by the user) and Discord runs, this thread keeps
//! NoiseToggle's process id registered with the Vencord bridge (v4
//! `POST /stream-audio`), so a whole-screen share records NoiseToggle's stream
//! audio router instead of "every process except Discord". The router itself
//! runs only while the bridge reports such a share and stops when it ends. If
//! NoiseToggle stops refreshing, the bridge's registration expires after five
//! seconds and Discord falls back to its own capture.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use noisetoggle_config::{AppLog, ScreenShareSettings};
use noisetoggle_integrations::discord::DiscordClient;
use noisetoggle_platform::processes::list_processes;
use noisetoggle_platform::stream_audio_router::{Exclusions, StreamAudioRouter};

const POLL_INTERVAL: Duration = Duration::from_secs(1);
const WAVE_LINK_PROCESS: &str = "elgato.wavelink";
const DISCORD_PROCESSES: &[&str] = &["discord", "discordptb", "discordcanary"];

pub struct StreamAudioController {
    stop: Arc<AtomicBool>,
    exclusions: Arc<Mutex<Exclusions>>,
    thread: Option<JoinHandle<()>>,
}

impl StreamAudioController {
    pub fn start(
        bridge_port: i32,
        bridge_token: String,
        settings: &ScreenShareSettings,
        log: AppLog,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let exclusions = Arc::new(Mutex::new(exclusions_from(settings)));
        let thread_stop = Arc::clone(&stop);
        let thread_exclusions = Arc::clone(&exclusions);
        let thread = std::thread::Builder::new()
            .name("stream-audio-controller".into())
            .spawn(move || {
                run(
                    bridge_port,
                    bridge_token,
                    thread_exclusions,
                    log,
                    &thread_stop,
                )
            })
            .ok();
        Self {
            stop,
            exclusions,
            thread,
        }
    }

    /// Applies changed Settings; a running share picks them up within a second.
    pub fn update(&self, settings: &ScreenShareSettings) {
        if let Ok(mut exclusions) = self.exclusions.lock() {
            *exclusions = exclusions_from(settings);
        }
    }
}

impl Drop for StreamAudioController {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn exclusions_from(settings: &ScreenShareSettings) -> Exclusions {
    Exclusions {
        wave_link: settings.exclude_wave_link,
        apps: settings.excluded_apps.clone(),
    }
}

fn run(
    bridge_port: i32,
    bridge_token: String,
    exclusions: Arc<Mutex<Exclusions>>,
    log: AppLog,
    stop: &AtomicBool,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            log.error("Stream audio routing could not start.", Some(&error));
            return;
        }
    };
    let client = DiscordClient::new(bridge_port, bridge_token);
    let own_pid = std::process::id();
    let mut registered = false;
    let mut router: Option<StreamAudioRouter> = None;
    let mut retry_router_after_share = false;

    while !stop.load(Ordering::SeqCst) {
        let (wave_link, discord) = running_apps();
        // Routing is needed to drop Wave Link's duplicate, or when the user
        // excluded apps of their own. Otherwise Discord keeps its own capture.
        let wanted = exclusions
            .lock()
            .map(|e| (e.wave_link && wave_link) || !e.apps.is_empty())
            .unwrap_or(false);

        let active = if wanted && discord {
            match runtime.block_on(client.set_stream_audio_target(Some(own_pid))) {
                Ok(active) => {
                    registered = true;
                    active
                }
                Err(_) => false,
            }
        } else {
            if registered && discord {
                let _ = runtime.block_on(client.set_stream_audio_target(None));
            }
            registered = false;
            false
        };

        if active && router.is_none() && !retry_router_after_share {
            let router_log = log.clone();
            match StreamAudioRouter::start(Arc::clone(&exclusions), move |message| {
                router_log.info(message)
            }) {
                Ok(started) => router = Some(started),
                Err(error) => {
                    // Try again on the next share, not every second.
                    retry_router_after_share = true;
                    log.error("Stream audio router could not start.", Some(&error));
                }
            }
        } else if !active {
            retry_router_after_share = false;
            if let Some(running) = router.take() {
                running.stop();
                log.info("Stream audio router stopped; the screen share ended.");
            }
        }

        std::thread::sleep(POLL_INTERVAL);
    }

    if let Some(running) = router.take() {
        running.stop();
    }
    if registered {
        let _ = runtime.block_on(client.set_stream_audio_target(None));
    }
}

fn running_apps() -> (bool, bool) {
    let Ok(processes) = list_processes() else {
        return (false, false);
    };
    let mut wave_link = false;
    let mut discord = false;
    for process in processes {
        let name = process.name.to_ascii_lowercase();
        wave_link |= name == WAVE_LINK_PROCESS;
        discord |= DISCORD_PROCESSES.contains(&name.as_str());
    }
    (wave_link, discord)
}
