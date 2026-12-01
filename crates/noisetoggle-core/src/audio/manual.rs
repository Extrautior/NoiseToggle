//! Toggle transition ported from `TrayAppContext.ToggleAsync` / `SwitchToModeAsync`.
//!
//! Extracted verbatim in behaviour: busy guard, status/log strings, persistence,
//! success / partial / no-success outcomes, toast suppression under iCUE and the
//! single error path.

use noisetoggle_config::{AppSettings, ToggleMode};

use super::apply::apply_states;
use super::{AudioCoordinator, AudioEvent, AudioObserver, AudioPort, Severity};

impl AudioCoordinator {
    pub async fn toggle(
        &mut self,
        settings: &mut AppSettings,
        port: &impl AudioPort,
        observer: &mut impl AudioObserver,
    ) {
        let next_mode = if settings.last_mode == ToggleMode::BROADCAST {
            ToggleMode::KRISP
        } else {
            ToggleMode::BROADCAST
        };
        self.switch_to_mode(
            next_mode,
            !settings.use_icue_broadcast,
            settings,
            port,
            observer,
        )
        .await;
    }

    async fn switch_to_mode(
        &mut self,
        next_mode: ToggleMode,
        show_balloon: bool,
        settings: &mut AppSettings,
        port: &impl AudioPort,
        observer: &mut impl AudioObserver,
    ) {
        if self.busy {
            return;
        }

        self.busy = true;
        observer.event(AudioEvent::ToggleEnabled(false));

        let mode = next_mode.to_string();
        let mut failures: Vec<String> = Vec::new();
        let mut successes: usize = 0;

        let outcome: Result<(), String> = async {
            observer.event(AudioEvent::Status(format!("Switching to {mode}...")));
            observer.event(AudioEvent::Log {
                message: format!("Switching from {} to {mode}.", settings.last_mode),
                error: None,
            });

            let (broadcast_enabled, krisp) = if next_mode == ToggleMode::KRISP {
                (false, true)
            } else {
                (true, false)
            };
            successes +=
                apply_states(port, observer, broadcast_enabled, krisp, &mut failures).await;

            if successes > 0 {
                settings.last_mode = next_mode;
                observer
                    .save_settings(settings)
                    .map_err(|err| err.to_string())?;
                observer.event(AudioEvent::Status(format!(
                    "Mode: {mode} ({})",
                    settings.hotkey.as_deref().unwrap_or_default()
                )));
            }

            if failures.is_empty() {
                if show_balloon {
                    observer.event(AudioEvent::Balloon {
                        title: "NoiseToggle".to_string(),
                        message: format!("Switched to {mode} mode."),
                        severity: Severity::Info,
                    });
                }
            } else if successes > 0 {
                observer.event(AudioEvent::Status(format!(
                    "Partial: {mode} ({})",
                    settings.hotkey.as_deref().unwrap_or_default()
                )));
                observer.event(AudioEvent::Log {
                    message: format!("Partial toggle to {mode}: {}", failures.join("; ")),
                    error: None,
                });
                if show_balloon {
                    observer.event(AudioEvent::Balloon {
                        title: "NoiseToggle partial toggle".to_string(),
                        message: failures.join("\r\n"),
                        severity: Severity::Warning,
                    });
                }
            } else {
                return Err(failures.join("\r\n"));
            }

            Ok(())
        }
        .await;

        if let Err(message) = outcome {
            observer.event(AudioEvent::Log {
                message: "Toggle failed.".to_string(),
                error: Some(message.clone()),
            });
            observer.event(AudioEvent::Status(format!("Error: {message}")));
            if show_balloon {
                observer.event(AudioEvent::Balloon {
                    title: "NoiseToggle error".to_string(),
                    message,
                    severity: Severity::Error,
                });
            }
        }

        observer.event(AudioEvent::ToggleEnabled(true));
        self.busy = false;
    }
}
