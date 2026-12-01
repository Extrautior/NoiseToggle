//! Auto game monitor port of `CheckGameMonitorAsync`/`ApplyRuleAsync`.

use noisetoggle_config::{AppSettings, GameRule, ordinal_ignore_case_eq};

use super::apply::apply_states;
use super::restore::snapshot_text;
use super::{AudioCoordinator, AudioEvent, AudioObserver, AudioPort, Severity};
use crate::game_selection::find_active_game_rule;

impl AudioCoordinator {
    pub fn record_current_game(
        &mut self,
        settings: &AppSettings,
        process_names: impl IntoIterator<Item = String>,
    ) -> Result<(), crate::game_selection::DuplicateGameRule> {
        self.active_game = find_active_game_rule(&settings.game_rules, process_names)?
            .map(|rule| rule.process_name.clone());
        Ok(())
    }

    /// Mirrors `TrayAppContext.CheckGameMonitorAsync`.
    pub async fn poll_games(
        &mut self,
        settings: &AppSettings,
        port: &impl AudioPort,
        observer: &mut impl AudioObserver,
        process_names: impl IntoIterator<Item = String>,
    ) -> Result<(), crate::game_selection::DuplicateGameRule> {
        if self.busy {
            return Ok(());
        }

        if !settings.auto_switch_for_games || settings.game_rules.is_empty() {
            if self.before_game.is_some() {
                observer.event(AudioEvent::Log {
                    message: "Auto game monitor disabled while a game rule was active; \
                              restoring captured pre-game state."
                        .to_string(),
                    error: None,
                });
                self.restore(settings, port, observer).await;
            }

            self.active_game = None;
            return Ok(());
        }

        let active_rule = find_active_game_rule(&settings.game_rules, process_names)?;
        let active_process = active_rule.as_ref().map(|rule| rule.process_name.clone());

        let unchanged = match (&active_process, &self.active_game) {
            (None, None) => true,
            (Some(next), Some(previous)) => ordinal_ignore_case_eq(next, previous),
            _ => false,
        };
        if unchanged {
            return Ok(());
        }

        self.active_game = active_process;

        let Some(rule) = active_rule else {
            observer.event(AudioEvent::Log {
                message: "Auto game monitor detected game exit.".to_string(),
                error: None,
            });
            self.restore(settings, port, observer).await;
            return Ok(());
        };

        if self.before_game.is_none() {
            let state = Self::capture(port, observer).await;
            self.before_game = Some(state);
            observer.event(AudioEvent::Log {
                message: format!(
                    "Auto game monitor captured pre-game state: {}.",
                    snapshot_text(&state)
                ),
                error: None,
            });
        }

        observer.event(AudioEvent::Log {
            message: format!(
                "Auto game monitor applying rule for {}: {}.",
                rule.process_name,
                rule.action_text()
            ),
            error: None,
        });
        self.apply_rule(settings, rule, port, observer).await;

        Ok(())
    }

    /// Mirrors `TrayAppContext.ApplyRuleAsync`.
    async fn apply_rule(
        &mut self,
        settings: &AppSettings,
        rule: &GameRule,
        port: &impl AudioPort,
        observer: &mut impl AudioObserver,
    ) {
        if self.busy {
            return;
        }

        self.busy = true;
        observer.event(AudioEvent::ToggleEnabled(false));
        let mut failures: Vec<String> = Vec::new();

        observer.event(AudioEvent::Status(format!("Game: {}", rule.process_name)));
        let successes = apply_states(
            port,
            observer,
            rule.broadcast_noise_removal_enabled,
            rule.krisp_enabled,
            &mut failures,
        )
        .await;
        if successes > 0 {
            observer.event(AudioEvent::Status(format!("Game: {}", rule.process_name)));
            observer.event(AudioEvent::Log {
                message: format!(
                    "Auto game monitor applied game rule for {}: {}.",
                    rule.process_name,
                    rule.action_text()
                ),
                error: None,
            });
        }

        if !failures.is_empty() {
            observer.event(AudioEvent::Log {
                message: format!("Auto game monitor partial failure: {}", failures.join("; ")),
                error: None,
            });
            if !settings.use_icue_broadcast {
                observer.event(AudioEvent::Balloon {
                    title: "NoiseToggle game rule partial failure".to_string(),
                    message: failures.join("\r\n"),
                    severity: Severity::Warning,
                });
            }
        }

        observer.event(AudioEvent::ToggleEnabled(true));
        self.busy = false;
    }
}
