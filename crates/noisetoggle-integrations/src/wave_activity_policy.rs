//! Pure Wave Link activity tracking: channel-alias matching, peak aggregation,
//! activity hold windows and per-process channel maps. No COM, no GUI, no device
//! contact: readings are supplied by a platform reader, and all reader/device
//! error paths remain the platform's concern.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::time::Duration;

pub const POLL_INTERVAL: Duration = Duration::from_millis(100);
pub const SESSION_REFRESH_INTERVAL: Duration = Duration::from_millis(250);
pub const ENDPOINT_REFRESH_INTERVAL: Duration = Duration::from_secs(10);

/// Case-insensitive channel alias (upstream `StringComparer.OrdinalIgnoreCase`).
#[derive(Clone)]
pub struct ChannelName {
    original: String,
    folded: String,
}

impl ChannelName {
    pub fn new(name: impl Into<String>) -> Self {
        let original = name.into();
        let folded = original.to_lowercase();
        Self { original, folded }
    }

    pub fn as_str(&self) -> &str {
        &self.original
    }
}

impl PartialEq for ChannelName {
    fn eq(&self, other: &Self) -> bool {
        self.folded == other.folded
    }
}

impl Eq for ChannelName {}

impl Hash for ChannelName {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.folded.hash(state);
    }
}

impl fmt::Debug for ChannelName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ChannelName").field(&self.original).finish()
    }
}

#[derive(Clone, Debug)]
pub struct EndpointReading {
    pub endpoint_name: String,
    pub peak: f32,
}

#[derive(Clone, Debug)]
pub struct SessionReading {
    pub endpoint_name: String,
    pub process_id: i32,
    pub peak: f32,
}

#[derive(Clone, Debug, Default)]
pub struct WaveReading {
    pub endpoints: Vec<EndpointReading>,
    pub sessions: Vec<SessionReading>,
}

/// Immutable snapshot delivered to the controller.
#[derive(Clone, Debug, Default)]
pub struct WaveActivitySnapshot {
    peaks: HashMap<ChannelName, f32>,
    active: HashSet<ChannelName>,
    process_channels: HashMap<i32, HashSet<ChannelName>>,
}

impl WaveActivitySnapshot {
    pub fn peaks(&self) -> &HashMap<ChannelName, f32> {
        &self.peaks
    }

    pub fn active(&self) -> &HashSet<ChannelName> {
        &self.active
    }

    pub fn process_channels(&self) -> &HashMap<i32, HashSet<ChannelName>> {
        &self.process_channels
    }

    pub fn peak(&self, channel: &ChannelName) -> Option<f32> {
        self.peaks.get(channel).copied()
    }

    pub fn is_active(&self, channel: &ChannelName) -> bool {
        self.active.contains(channel)
    }
}

pub struct WaveActivityMonitor {
    channels: Vec<ChannelName>,
    threshold: f32,
    hold: Duration,
    last_active: HashMap<ChannelName, Duration>,
}

impl WaveActivityMonitor {
    pub fn new(
        channels: impl IntoIterator<Item = ChannelName>,
        threshold: f32,
        hold: Duration,
    ) -> Self {
        Self {
            channels: channels.into_iter().collect(),
            threshold,
            hold,
            last_active: HashMap::new(),
        }
    }

    pub fn update_channels(&mut self, channels: impl IntoIterator<Item = ChannelName>) {
        self.channels = channels.into_iter().collect();
    }

    pub fn channels(&self) -> &[ChannelName] {
        &self.channels
    }

    /// Process one reader-supplied recording stamped at monotonic `now`.
    pub fn process(&mut self, reading: &WaveReading, now: Duration) -> WaveActivitySnapshot {
        let mut peaks: HashMap<ChannelName, f32> = HashMap::new();
        for endpoint in &reading.endpoints {
            let Some(channel) = self.channel_for(&endpoint.endpoint_name).cloned() else {
                continue;
            };
            let slot = peaks.entry(channel.clone()).or_insert(0.0);
            *slot = slot.max(endpoint.peak);
            if endpoint.peak >= self.threshold {
                self.last_active.insert(channel, now);
            }
        }

        let mut process_channels: HashMap<i32, HashSet<ChannelName>> = HashMap::new();
        for session in &reading.sessions {
            if session.process_id <= 0 || session.peak < self.threshold {
                continue;
            }
            let Some(channel) = self.channel_for(&session.endpoint_name).cloned() else {
                continue;
            };
            process_channels
                .entry(session.process_id)
                .or_default()
                .insert(channel);
        }

        let active = self
            .last_active
            .iter()
            .filter(|(_, seen)| now.saturating_sub(**seen) <= self.hold)
            .map(|(channel, _)| channel.clone())
            .collect();

        WaveActivitySnapshot {
            peaks,
            active,
            process_channels,
        }
    }

    fn channel_for(&self, endpoint_name: &str) -> Option<&ChannelName> {
        self.channels
            .iter()
            .find(|channel| endpoint_matches_channel(endpoint_name, channel))
    }
}

/// Upstream `Matches`: exact, `name (` or `name - ` prefix, case-insensitive.
pub fn endpoint_matches_channel(endpoint_name: &str, channel: &ChannelName) -> bool {
    let endpoint = endpoint_name.to_lowercase();
    if endpoint == channel.folded {
        return true;
    }
    match endpoint.strip_prefix(&channel.folded) {
        Some(rest) => rest.starts_with(" (") || rest.starts_with(" - "),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(endpoints: &[(&str, f32)], sessions: &[(&str, i32, f32)]) -> WaveReading {
        WaveReading {
            endpoints: endpoints
                .iter()
                .map(|(name, peak)| EndpointReading {
                    endpoint_name: (*name).to_string(),
                    peak: *peak,
                })
                .collect(),
            sessions: sessions
                .iter()
                .map(|(name, id, peak)| SessionReading {
                    endpoint_name: (*name).to_string(),
                    process_id: *id,
                    peak: *peak,
                })
                .collect(),
        }
    }

    #[test]
    fn hold_window_alias_matching_and_process_map() {
        let game = ChannelName::new("Game");
        let music = ChannelName::new("Music");
        let mut monitor = WaveActivityMonitor::new(
            [game.clone(), music.clone()],
            0.05,
            Duration::from_millis(500),
        );

        let first = monitor.process(
            &reading(
                &[("game (Yeti X)", 0.4), ("Music - Line", 0.01)],
                &[("Game (Yeti X)", 42, 0.3), ("Music - Line", 0, 0.9)],
            ),
            Duration::ZERO,
        );
        assert_eq!(first.peak(&game), Some(0.4));
        assert!(first.is_active(&game));
        assert!(!first.is_active(&music));
        assert_eq!(first.process_channels().get(&42).map(|s| s.len()), Some(1));

        let quiet = reading(&[("Game (Yeti X)", 0.0), ("Music - Line", 0.2)], &[]);
        let held = monitor.process(&quiet, Duration::from_millis(400));
        assert!(held.is_active(&game));
        assert!(held.is_active(&ChannelName::new("music")));
        assert!(held.process_channels().is_empty());

        let expired = monitor.process(&quiet, Duration::from_millis(501));
        assert!(!expired.is_active(&game));
        assert!(expired.is_active(&music));
    }
}
