//! Pre-game audio snapshot capture and restoration.

use std::time::Duration;

use noisetoggle_config::AppSettings;
use tokio::time::timeout;

use super::apply::try_step;
use super::{AudioCoordinator, AudioEvent, AudioObserver, AudioPort, SavedAudioState, Severity};

/// Per-object timeout applied to each individual pre-game state capture.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(4);
const TIMED_OUT: &str = "timed out after 4 seconds";
const BROADCAST_CAPTURE_FAILED: &str = "Could not capture pre-game NVIDIA Broadcast state.";
const DISCORD_CAPTURE_FAILED: &str = "Could not capture pre-game Discord noise suppression mode.";

fn log_capture_failure(observer: &mut impl AudioObserver, message: &str, error: String) {
    observer.event(AudioEvent::Log {
        message: message.to_string(),
        error: Some(error),
    });
}

/// Renders the snapshot exactly like the upstream `AudioStateSnapshot.ToString()`.
pub(super) fn snapshot_text(state: &SavedAudioState) -> String {
    let broadcast = match state.broadcast_enabled {
        Some(value) => {
            if value {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        None => "unknown".to_string(),
    };
    let discord = match state.discord_mode {
        Some(mode) => format!("{mode:?}"),
        None => "unknown".to_string(),
    };
    format!("Broadcast={broadcast}, Discord suppression={discord}")
}

impl AudioCoordinator {
    pub(super) async fn capture(
        port: &impl AudioPort,
        observer: &mut impl AudioObserver,
    ) -> SavedAudioState {
        let broadcast = match timeout(CAPTURE_TIMEOUT, port.broadcast_state()).await {
            Ok(Ok(state)) => state,
            Ok(Err(detail)) => {
                log_capture_failure(observer, BROADCAST_CAPTURE_FAILED, detail);
                None
            }
            Err(_) => {
                log_capture_failure(observer, BROADCAST_CAPTURE_FAILED, TIMED_OUT.to_string());
                None
            }
        };

        let discord_mode = match timeout(CAPTURE_TIMEOUT, port.discord_mode()).await {
            Ok(Ok(mode)) => Some(mode),
            Ok(Err(detail)) => {
                log_capture_failure(observer, DISCORD_CAPTURE_FAILED, detail);
                None
            }
            Err(_) => {
                log_capture_failure(observer, DISCORD_CAPTURE_FAILED, TIMED_OUT.to_string());
                None
            }
        };

        SavedAudioState {
            broadcast_enabled: broadcast,
            discord_mode,
        }
    }

    pub(super) async fn restore(
        &mut self,
        settings: &AppSettings,
        port: &impl AudioPort,
        observer: &mut impl AudioObserver,
    ) {
        let Some(snapshot) = self.before_game else {
            return;
        };
        if self.busy {
            return;
        }
        self.before_game = None;
        self.busy = true;
        observer.event(AudioEvent::ToggleEnabled(false));
        let mut failures: Vec<String> = Vec::new();
        let mut successes: u32 = 0;

        observer.event(AudioEvent::Status(
            "Restoring pre-game audio...".to_string(),
        ));
        observer.event(AudioEvent::Log {
            message: format!(
                "Auto game monitor restoring pre-game state: {}.",
                snapshot_text(&snapshot)
            ),
            error: None,
        });

        let broadcast_name = port.broadcast_name().to_string();
        if let Some(enabled) = snapshot.broadcast_enabled {
            if try_step(
                observer,
                &broadcast_name,
                port.set_broadcast(enabled),
                &mut failures,
                30,
            )
            .await
            {
                successes += 1;
            }
        } else {
            failures.push(format!("{broadcast_name}: previous state was unknown"));
        }

        if let Some(mode) = snapshot.discord_mode {
            if try_step(
                observer,
                "Discord noise suppression",
                port.set_discord(mode),
                &mut failures,
                5,
            )
            .await
            {
                successes += 1;
            }
        } else {
            failures.push("Discord noise suppression: previous mode was unknown".to_string());
        }

        if successes > 0 {
            observer.event(AudioEvent::Log {
                message: "Auto game monitor restored pre-game state.".to_string(),
                error: None,
            });
            observer.event(AudioEvent::Status(format!(
                "Mode: {} ({})",
                settings.last_mode,
                settings.hotkey.as_deref().unwrap_or_default()
            )));
        }

        if !failures.is_empty() {
            observer.event(AudioEvent::Log {
                message: format!(
                    "Auto game monitor restore partial failure: {}",
                    failures.join("; ")
                ),
                error: None,
            });
            if !settings.use_icue_broadcast {
                observer.event(AudioEvent::Balloon {
                    title: "NoiseToggle restore partial failure".to_string(),
                    message: failures.join("\r\n"),
                    severity: Severity::Warning,
                });
            }
        }

        observer.event(AudioEvent::ToggleEnabled(true));
        self.busy = false;
    }
}
