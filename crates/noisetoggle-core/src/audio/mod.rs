//! Ports and state for NoiseToggle suppression transitions.

mod apply;
mod game;
mod manual;
mod restore;

use std::future::Future;

use noisetoggle_config::AppSettings;

use crate::DiscordSuppressionMode;

pub trait AudioPort {
    fn broadcast_name(&self) -> &str;
    fn broadcast_state(&self) -> impl Future<Output = Result<Option<bool>, String>> + Send;
    fn set_broadcast(&self, enabled: bool) -> impl Future<Output = Result<(), String>> + Send;
    fn discord_mode(&self) -> impl Future<Output = Result<DiscordSuppressionMode, String>> + Send;
    fn set_discord(
        &self,
        mode: DiscordSuppressionMode,
    ) -> impl Future<Output = Result<(), String>> + Send;
}

pub trait AudioObserver {
    fn event(&mut self, event: AudioEvent);
    fn save_settings(&mut self, settings: &mut AppSettings) -> Result<(), String>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioEvent {
    ToggleEnabled(bool),
    Status(String),
    Log {
        message: String,
        error: Option<String>,
    },
    Balloon {
        title: String,
        message: String,
        severity: Severity,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SavedAudioState {
    broadcast_enabled: Option<bool>,
    discord_mode: Option<DiscordSuppressionMode>,
}

#[derive(Default)]
pub struct AudioCoordinator {
    busy: bool,
    active_game: Option<String>,
    before_game: Option<SavedAudioState>,
}

impl AudioCoordinator {
    pub fn can_select_broadcast_provider(&self) -> bool {
        !self.busy && self.active_game.is_none() && self.before_game.is_none()
    }

    /// True while a captured pre-game snapshot still needs to be restored. A
    /// pending restore is the only reason to poll when automatic switching is
    /// disabled, so callers can skip work that has no observable effect.
    pub fn has_pre_game_state(&self) -> bool {
        self.before_game.is_some()
    }
}
