//! Data contract for the Settings "Updates" page.
//!
//! Presentation renders [`UpdatesStatus`] and asks the host to perform an
//! update action through [`UpdateActions`]; it never touches the network, the
//! installer or the update state directory itself. Preferences are stored by
//! the host in `%LOCALAPPDATA%\NoiseToggle\Updates\preferences.json`, separate
//! from `settings.json`.
//!
//! The page is immediate-apply (like the Integrations page): changing a toggle
//! or the install behavior calls the host immediately and is not part of the
//! Settings Apply/Cancel draft. The update preferences do not belong to
//! `settings.json`, so a draft round trip would have to thread a second
//! settings model through the shell for no benefit.

use crate::settings_general::Rect;

pub const TITLE: &str = "Updates";
pub const SUBTITLE: &str = "Keep NoiseToggle up to date with signed, verified releases.";
pub const REPOSITORY_URL: &str = "https://github.com/Extrautior/NoiseToggle";

/// Maximum release-note lines rendered on the page (the label is fixed height).
pub const NOTES_MAX_LINES: usize = 6;
/// Conservative character width for the 9 pt notes label.
pub const NOTES_MAX_COLUMNS: usize = 96;
/// Placeholder shown when a release carries no body text.
pub const NO_NOTES: &str = "No release notes were provided for this version.";

/// Card surfaces painted by the settings shell, in page-local coordinates.
pub(crate) const CARDS: &[Rect] = &[
    Rect {
        x: 28,
        y: 100,
        w: 714,
        h: 150,
    },
    Rect {
        x: 28,
        y: 266,
        w: 714,
        h: 178,
    },
    Rect {
        x: 28,
        y: 458,
        w: 714,
        h: 176,
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateInstallMode {
    Automatic,
    Ask,
}

impl UpdateInstallMode {
    pub const ALL: [Self; 2] = [Self::Automatic, Self::Ask];

    pub fn label(self) -> &'static str {
        match self {
            Self::Automatic => "Install automatically",
            Self::Ask => "Ask before installing",
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::Automatic => 0,
            Self::Ask => 1,
        }
    }

    pub fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Ask,
            _ => Self::Automatic,
        }
    }
}

/// Host-neutral mirror of `app_update::Preferences`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UpdatePreferences {
    pub auto_check: bool,
    pub auto_download: bool,
    pub install_mode: UpdateInstallMode,
}

impl Default for UpdatePreferences {
    fn default() -> Self {
        Self {
            auto_check: true,
            auto_download: true,
            install_mode: UpdateInstallMode::Automatic,
        }
    }
}

/// Snapshot of the updater/controller state shown on the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdatePageState {
    Idle,
    Checking,
    UpToDate {
        checked_at: String,
    },
    Available {
        version: String,
        notes: String,
        html_url: String,
    },
    Downloading {
        received: u64,
        total: u64,
    },
    Ready {
        version: String,
        notes: String,
        html_url: String,
    },
    Installing,
    Error {
        message: String,
        retry_at: Option<String>,
    },
    Disabled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdatesStatus {
    pub installed_version: String,
    pub latest_version: Option<String>,
    pub state: UpdatePageState,
    pub preferences: UpdatePreferences,
}

/// Remembers the snapshot the Updates page last rendered.
///
/// The settings dialog refreshes its pages after every `WM_APP` wake-up, and
/// the wave HUD stream posts one roughly every 100 ms while Wave Link is
/// connected. Rewriting `SetWindowText`/`BM_SETCHECK` or invalidating controls
/// for an unchanged snapshot made the page repaint continuously (a visible
/// flicker), so the page now renders only when this comparison reports a
/// change.
#[derive(Default, Debug)]
pub struct RenderCache {
    last: Option<(UpdatesStatus, bool)>,
}

impl RenderCache {
    /// `true` when the page must rewrite its controls, remembering `status`
    /// and `pending_install` for the next comparison. An unchanged snapshot
    /// never allocates.
    pub fn should_render(&mut self, status: &UpdatesStatus, pending_install: bool) -> bool {
        if let Some((cached, cached_pending)) = &self.last
            && *cached_pending == pending_install
            && cached == status
        {
            return false;
        }
        self.last = Some((status.clone(), pending_install));
        true
    }

    /// Forgets the rendered snapshot (the next refresh renders unconditionally).
    pub fn invalidate(&mut self) {
        self.last = None;
    }
}

impl Default for UpdatesStatus {
    fn default() -> Self {
        Self {
            installed_version: env!("CARGO_PKG_VERSION").to_owned(),
            latest_version: None,
            state: UpdatePageState::Idle,
            preferences: UpdatePreferences::default(),
        }
    }
}

impl UpdatesStatus {
    /// The single status sentence shown under the version rows.
    pub fn status_line(&self) -> String {
        match &self.state {
            UpdatePageState::Idle => "Not checked yet".to_owned(),
            UpdatePageState::Checking => "Checking\u{2026}".to_owned(),
            UpdatePageState::UpToDate { checked_at } => {
                if checked_at.trim().is_empty() {
                    "Up to date".to_owned()
                } else {
                    format!(
                        "Up to date \u{00B7} checked {}",
                        format_checked_at(checked_at)
                    )
                }
            }
            UpdatePageState::Available { version, .. } => {
                format!("Update available \u{00B7} {version}")
            }
            UpdatePageState::Downloading { received, total } => {
                if *total == 0 {
                    format!("Downloading {}", format_bytes(*received))
                } else {
                    format!("Downloading {}%", percent(*received, *total))
                }
            }
            UpdatePageState::Ready { version, .. } => {
                format!("Ready to install \u{00B7} {version}")
            }
            UpdatePageState::Installing => "Installing\u{2026}".to_owned(),
            UpdatePageState::Error { message, retry_at } => match retry_at {
                Some(retry) if !retry.trim().is_empty() => format!(
                    "Error: {message} (retry after {})",
                    format_checked_at(retry)
                ),
                _ => format!("Error: {message}"),
            },
            UpdatePageState::Disabled => "Automatic checks are off".to_owned(),
        }
    }

    pub fn release_notes(&self) -> Option<&str> {
        match &self.state {
            UpdatePageState::Available { notes, .. } | UpdatePageState::Ready { notes, .. } => {
                Some(notes)
            }
            _ => None,
        }
    }

    pub fn release_url(&self) -> Option<&str> {
        match &self.state {
            UpdatePageState::Available { html_url, .. }
            | UpdatePageState::Ready { html_url, .. } => Some(html_url),
            _ => None,
        }
    }

    pub fn is_error(&self) -> bool {
        matches!(self.state, UpdatePageState::Error { .. })
    }

    pub fn can_download(&self) -> bool {
        matches!(self.state, UpdatePageState::Available { .. })
    }

    pub fn is_ready(&self) -> bool {
        matches!(self.state, UpdatePageState::Ready { .. })
    }

    pub fn notes_preview(&self) -> String {
        match self.release_notes() {
            Some(notes) => format_release_notes(notes, NOTES_MAX_LINES, NOTES_MAX_COLUMNS),
            None => String::new(),
        }
    }
}

/// Host hook used by the Updates page. All methods run on the UI thread and
/// must be cheap: `check_now`/`download_now` only wake the updater worker and
/// `install_now` only asks the host to install at its next safe moment.
pub trait UpdateActions {
    fn status(&self) -> UpdatesStatus;
    fn check_now(&self);
    fn download_now(&self);
    fn install_now(&self);
    fn set_preferences(&self, preferences: UpdatePreferences);
}

/// Formats an RFC 3339 UTC timestamp (`2026-12-01T12:34:56Z`) compactly.
pub fn format_checked_at(value: &str) -> String {
    let value = value.trim();
    let bytes = value.as_bytes();
    if bytes.len() >= 16
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
        && let (Some(date), Some(time)) = (value.get(..10), value.get(11..16))
    {
        return format!("{date} {time} UTC");
    }
    value.to_owned()
}

/// Percentage complete, clamped to 0..=100 and tolerant of a zero total.
pub fn percent(received: u64, total: u64) -> u64 {
    if total == 0 {
        return received.min(100);
    }
    ((received as u128 * 100) / total as u128).min(100) as u64
}

/// Human-readable byte count for the no-total download state.
pub fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    if bytes >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.0} KiB", bytes as f64 / KIB as f64)
    } else {
        format!("{bytes} B")
    }
}

/// Word-wraps release notes as plain text and truncates to the page height.
pub fn format_release_notes(notes: &str, max_lines: usize, max_columns: usize) -> String {
    let notes = notes.replace("\r\n", "\n").replace('\r', "\n");
    let notes = notes.trim();
    if notes.is_empty() {
        return NO_NOTES.to_owned();
    }
    let max_lines = max_lines.max(1);
    let max_columns = max_columns.max(8);

    let mut lines: Vec<String> = Vec::new();
    let mut truncated = false;
    'outer: for raw in notes.lines() {
        let raw = raw.trim_end();
        if raw.is_empty() {
            if !lines.is_empty() && lines.len() < max_lines {
                lines.push(String::new());
            }
            continue;
        }
        for wrapped in wrap_line(raw, max_columns) {
            if lines.len() == max_lines {
                truncated = true;
                break 'outer;
            }
            lines.push(wrapped);
        }
    }

    if truncated && let Some(last) = lines.last_mut() {
        let mut trimmed: String = last.chars().take(max_columns.saturating_sub(1)).collect();
        trimmed.push('\u{2026}');
        *last = trimmed;
    }
    lines.join("\n")
}

fn wrap_line(line: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in line.split_whitespace() {
        let mut word = word;
        while word.chars().count() > width {
            if !current.is_empty() {
                lines.push(std::mem::take(&mut current));
            }
            let split: String = word.chars().take(width).collect();
            lines.push(split);
            word = &word[word
                .char_indices()
                .nth(width)
                .map(|(i, _)| i)
                .unwrap_or(word.len())..];
        }
        let word_len = word.chars().count();
        let current_len = current.chars().count();
        if current.is_empty() {
            current.push_str(word);
        } else if current_len + 1 + word_len <= width {
            current.push(' ');
            current.push_str(word);
        } else {
            lines.push(std::mem::take(&mut current));
            current.push_str(word);
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_lines_cover_every_state() {
        let base = UpdatesStatus::default();
        let line = |state| {
            UpdatesStatus {
                state,
                ..base.clone()
            }
            .status_line()
        };
        assert_eq!(line(UpdatePageState::Idle), "Not checked yet");
        assert_eq!(line(UpdatePageState::Checking), "Checking\u{2026}");
        assert_eq!(
            line(UpdatePageState::UpToDate {
                checked_at: "2026-12-01T12:34:56Z".to_owned()
            }),
            "Up to date \u{00B7} checked 2026-12-01 12:34 UTC"
        );
        assert_eq!(
            line(UpdatePageState::Available {
                version: "1.1.0".to_owned(),
                notes: String::new(),
                html_url: String::new(),
            }),
            "Update available \u{00B7} 1.1.0"
        );
        assert_eq!(
            line(UpdatePageState::Downloading {
                received: 25,
                total: 100
            }),
            "Downloading 25%"
        );
        assert_eq!(
            line(UpdatePageState::Downloading {
                received: 2048,
                total: 0
            }),
            "Downloading 2 KiB"
        );
        assert_eq!(
            line(UpdatePageState::Ready {
                version: "1.1.0".to_owned(),
                notes: String::new(),
                html_url: String::new(),
            }),
            "Ready to install \u{00B7} 1.1.0"
        );
        assert_eq!(line(UpdatePageState::Installing), "Installing\u{2026}");
        assert_eq!(
            line(UpdatePageState::Error {
                message: "network down".to_owned(),
                retry_at: None,
            }),
            "Error: network down"
        );
        assert_eq!(line(UpdatePageState::Disabled), "Automatic checks are off");
    }

    #[test]
    fn checked_timestamps_are_compacted_but_garbage_is_kept() {
        assert_eq!(
            format_checked_at("2026-12-01T00:00:00Z"),
            "2026-12-01 00:00 UTC"
        );
        assert_eq!(format_checked_at("later"), "later");
        assert_eq!(format_checked_at(""), "");
    }

    #[test]
    fn percentages_and_bytes_are_bounded() {
        assert_eq!(percent(0, 0), 0);
        assert_eq!(percent(50, 0), 50);
        assert_eq!(percent(1, 3), 33);
        assert_eq!(percent(300, 100), 100);
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KiB");
        assert_eq!(format_bytes(3 * 1024 * 1024), "3.0 MiB");
    }

    #[test]
    fn release_notes_are_plain_text_and_truncated() {
        assert_eq!(format_release_notes("   ", 6, 96), NO_NOTES);
        assert_eq!(
            format_release_notes("Fixed a thing.\r\nAdded another.", 6, 96),
            "Fixed a thing.\nAdded another."
        );
        let long = "word ".repeat(80);
        let preview = format_release_notes(&long, 3, 20);
        assert_eq!(preview.lines().count(), 3);
        assert!(preview.ends_with('\u{2026}'));
        for line in preview.lines() {
            assert!(line.chars().count() <= 20);
        }
    }

    #[test]
    fn install_mode_round_trips() {
        for mode in UpdateInstallMode::ALL {
            assert_eq!(UpdateInstallMode::from_index(mode.index()), mode);
        }
        assert_eq!(
            UpdateInstallMode::from_index(99),
            UpdateInstallMode::Automatic
        );
    }

    #[test]
    fn an_unchanged_snapshot_renders_once() {
        // The dialog refreshes on every WM_APP wake-up (the wave HUD posts one
        // about every 100 ms); an unchanged snapshot must not rewrite controls.
        let status = UpdatesStatus::default();
        let mut cache = RenderCache::default();
        assert!(
            cache.should_render(&status, false),
            "the first refresh renders"
        );
        for _ in 0..100 {
            assert!(
                !cache.should_render(&status, false),
                "an identical snapshot must not repaint the page"
            );
        }
    }

    #[test]
    fn state_preference_and_pending_changes_render_once() {
        let base = UpdatesStatus::default();
        let mut cache = RenderCache::default();
        assert!(cache.should_render(&base, false));
        assert!(!cache.should_render(&base, false));

        let mut changed_state = base.clone();
        changed_state.state = UpdatePageState::UpToDate {
            checked_at: "2026-12-01T12:34:56Z".to_owned(),
        };
        assert!(cache.should_render(&changed_state, false));
        assert!(!cache.should_render(&changed_state, false));

        let mut changed_preferences = changed_state.clone();
        changed_preferences.preferences.auto_check = false;
        assert!(cache.should_render(&changed_preferences, false));
        assert!(!cache.should_render(&changed_preferences, false));

        assert!(cache.should_render(&changed_preferences, true));
        assert!(!cache.should_render(&changed_preferences, true));
        assert!(!cache.should_render(&changed_preferences, true));

        // An explicit invalidation forces the next refresh to render.
        cache.invalidate();
        assert!(cache.should_render(&changed_preferences, true));
    }
}
