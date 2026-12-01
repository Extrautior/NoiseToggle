//! Headless NoiseToggle application behavior.

pub mod audio;
pub mod game_selection;
pub mod maintenance_action;
pub mod settings_draft;

/// The three modes observed and restored through the Discord bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscordSuppressionMode {
    None,
    Standard,
    Krisp,
}

/// Wave Link state rendered by the HUD. A level and peak are fractions from
/// zero to one; index and channel counts are carried as seen by the controller.
#[derive(Debug, Clone, PartialEq)]
pub struct WaveLinkHudModel {
    pub channel: String,
    pub volume: f64,
    pub peak: f32,
    pub adjusting: bool,
    pub selected_index: usize,
    pub channel_count: usize,
    pub active_count: usize,
    pub mix: String,
    pub status: Option<String>,
}
