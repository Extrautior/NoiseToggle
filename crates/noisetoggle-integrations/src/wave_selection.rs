use crate::wave_codec::{WaveChannel, WaveLinkState, WaveMix};
use std::collections::HashSet;

#[derive(Clone, Debug)]
pub struct WaveSettings {
    pub mix: String,
    pub channels: Vec<String>,
    pub only_active_channels: bool,
    pub select_foreground_on_press: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefreshNotification {
    ChannelsRefreshed { count: usize },
}

#[derive(Clone, Debug)]
pub struct RefreshOutcome {
    pub mix: WaveMix,
    pub changed: bool,
    pub activity_names: Vec<String>,
    pub notification: Option<RefreshNotification>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefreshError {
    MixNotFound(String),
}

#[derive(Clone, Debug)]
pub struct WaveLinkControllerEngine {
    settings: WaveSettings,
    mix: Option<WaveMix>,
    all_channels: Vec<WaveChannel>,
    channels: Vec<WaveChannel>,
    selected: usize,
}

impl WaveLinkControllerEngine {
    pub fn new(settings: WaveSettings) -> Self {
        Self {
            settings,
            mix: None,
            all_channels: Vec::new(),
            channels: Vec::new(),
            selected: 0,
        }
    }

    pub fn settings(&self) -> &WaveSettings {
        &self.settings
    }

    pub fn mix(&self) -> Option<&WaveMix> {
        self.mix.as_ref()
    }

    pub fn all_channels(&self) -> &[WaveChannel] {
        &self.all_channels
    }

    pub fn channels(&self) -> &[WaveChannel] {
        &self.channels
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn refresh(
        &mut self,
        state: &WaveLinkState,
        active_names: &HashSet<String>,
        adjusting: bool,
        manual_mode: bool,
    ) -> Result<Option<RefreshOutcome>, RefreshError> {
        let refreshed_mix = state
            .mixes
            .iter()
            .find(|item| item.name.eq_ignore_ascii_case(&self.settings.mix))
            .cloned()
            .ok_or_else(|| RefreshError::MixNotFound(self.settings.mix.clone()))?;

        let refreshed_channels =
            resolve_configured_channels(&state.channels, &self.settings.channels);
        if refreshed_channels.is_empty() {
            return Ok(None);
        }

        let current_id = self.current_id();
        let changed = !identities_equal(&self.all_channels, &refreshed_channels);
        self.mix = Some(refreshed_mix.clone());
        self.all_channels = refreshed_channels.clone();
        if self.settings.only_active_channels {
            self.apply_active_filter(active_names, adjusting, manual_mode);
        } else {
            self.channels = self.all_channels.clone();
            self.selected = current_id
                .and_then(|id| self.channels.iter().position(|channel| channel.id == id))
                .unwrap_or(0);
        }

        let activity_names = refreshed_channels
            .iter()
            .map(|channel| channel.name.clone())
            .collect();
        let notification = changed.then_some(RefreshNotification::ChannelsRefreshed {
            count: refreshed_channels.len(),
        });
        Ok(Some(RefreshOutcome {
            mix: refreshed_mix,
            changed,
            activity_names,
            notification,
        }))
    }

    fn current_id(&self) -> Option<String> {
        self.channels
            .get(self.selected)
            .filter(|_| !self.channels.is_empty())
            .map(|channel| channel.id.clone())
    }

    fn apply_active_filter(
        &mut self,
        active_names: &HashSet<String>,
        adjusting: bool,
        manual_mode: bool,
    ) {
        if !self.settings.only_active_channels {
            return;
        }
        let current = self.channels.get(self.selected).cloned();
        let mut filtered: Vec<WaveChannel> = self
            .all_channels
            .iter()
            .filter(|channel| active_names.contains(&channel.name))
            .cloned()
            .collect();
        if adjusting
            && (!self.settings.select_foreground_on_press || manual_mode)
            && current
                .as_ref()
                .is_some_and(|c| filtered.iter().all(|item| item.id != c.id))
        {
            filtered.insert(0, current.clone().unwrap());
        }
        self.channels = filtered;
        self.selected = current
            .and_then(|c| self.channels.iter().position(|item| item.id == c.id))
            .unwrap_or(0);
    }
}

pub fn resolve_configured_channels(
    channels: &[WaveChannel],
    configured: &[String],
) -> Vec<WaveChannel> {
    if configured.is_empty() {
        return channels.to_vec();
    }
    configured
        .iter()
        .filter_map(|name| {
            channels
                .iter()
                .find(|channel| channel.name.eq_ignore_ascii_case(name))
                .cloned()
        })
        .collect()
}

fn identities_equal(left: &[WaveChannel], right: &[WaveChannel]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(a, b)| channel_identity(a).eq_ignore_ascii_case(&channel_identity(b)))
}

fn channel_identity(channel: &WaveChannel) -> String {
    format!("{}\n{}", channel.id, channel.name)
}
