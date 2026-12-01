use noisetoggle_config::{AppSettings, GameRule, ToggleMode};
use noisetoggle_core::DiscordSuppressionMode;
use noisetoggle_core::audio::{AudioCoordinator, AudioEvent, AudioObserver, AudioPort, Severity};
use std::sync::Mutex;

#[derive(Default)]
struct Obs {
    events: Vec<AudioEvent>,
    saves: usize,
}

impl AudioObserver for Obs {
    fn event(&mut self, e: AudioEvent) {
        self.events.push(e);
    }
    fn save_settings(&mut self, _s: &mut AppSettings) -> Result<(), String> {
        self.saves += 1;
        Ok(())
    }
}

struct St {
    broadcast: Option<bool>,
    discord: DiscordSuppressionMode,
    broadcast_calls: Vec<bool>,
    discord_calls: Vec<DiscordSuppressionMode>,
}

struct Port {
    fail_broadcast: bool,
    fail_discord: bool,
    inner: Mutex<St>,
}

impl Port {
    fn new(broadcast: Option<bool>, discord: DiscordSuppressionMode) -> Self {
        Self {
            fail_broadcast: false,
            fail_discord: false,
            inner: Mutex::new(St {
                broadcast,
                discord,
                broadcast_calls: Vec::new(),
                discord_calls: Vec::new(),
            }),
        }
    }
    fn snap(&self) -> (Option<bool>, DiscordSuppressionMode, usize, usize) {
        let s = self.inner.lock().unwrap();

        (
            s.broadcast,
            s.discord,
            s.broadcast_calls.len(),
            s.discord_calls.len(),
        )
    }
}

impl AudioPort for Port {
    fn broadcast_name(&self) -> &str {
        "Synthetic Mic"
    }
    async fn broadcast_state(&self) -> Result<Option<bool>, String> {
        Ok(self.inner.lock().unwrap().broadcast)
    }
    async fn set_broadcast(&self, enabled: bool) -> Result<(), String> {
        {
            let mut s = self.inner.lock().unwrap();
            s.broadcast_calls.push(enabled);
            if !self.fail_broadcast {
                s.broadcast = Some(enabled);
            }
        }
        if self.fail_broadcast {
            Err("broadcast unavailable".into())
        } else {
            Ok(())
        }
    }
    async fn discord_mode(&self) -> Result<DiscordSuppressionMode, String> {
        Ok(self.inner.lock().unwrap().discord)
    }
    async fn set_discord(&self, mode: DiscordSuppressionMode) -> Result<(), String> {
        {
            let mut s = self.inner.lock().unwrap();
            s.discord_calls.push(mode);
            if !self.fail_discord {
                s.discord = mode;
            }
        }
        if self.fail_discord {
            Err("discord unavailable".into())
        } else {
            Ok(())
        }
    }
}

fn rule(process: &str, broadcast: bool, krisp: bool) -> GameRule {
    GameRule {
        process_name: process.to_string(),
        broadcast_noise_removal_enabled: broadcast,
        krisp_enabled: krisp,
    }
}

fn game_settings(r: GameRule) -> AppSettings {
    AppSettings {
        auto_switch_for_games: true,
        game_rules: vec![r],
        ..Default::default()
    }
}

#[tokio::test]
async fn manual_toggle_both_directions() {
    let mut settings = AppSettings {
        last_mode: ToggleMode::BROADCAST,
        ..Default::default()
    };
    let port = Port::new(Some(true), DiscordSuppressionMode::Standard);
    let mut obs = Obs::default();
    let mut c = AudioCoordinator::default();

    c.toggle(&mut settings, &port, &mut obs).await;
    let (bc, dc, _, _) = port.snap();
    assert_eq!(settings.last_mode, ToggleMode::KRISP);
    assert_eq!(bc, Some(false));
    assert_eq!(dc, DiscordSuppressionMode::Krisp);
    assert_eq!(obs.saves, 1);

    c.toggle(&mut settings, &port, &mut obs).await;
    let (bc, dc, _, _) = port.snap();
    assert_eq!(settings.last_mode, ToggleMode::BROADCAST);
    assert_eq!(bc, Some(true));
    assert_eq!(dc, DiscordSuppressionMode::None);
    assert_eq!(obs.saves, 2);
}

#[tokio::test]
async fn partial_failure_still_persists_last_mode() {
    let mut settings = AppSettings {
        last_mode: ToggleMode::BROADCAST,
        ..Default::default()
    };
    let mut port = Port::new(Some(true), DiscordSuppressionMode::Standard);
    port.fail_broadcast = true;
    let mut obs = Obs::default();
    let mut c = AudioCoordinator::default();

    c.toggle(&mut settings, &port, &mut obs).await;
    assert_eq!(settings.last_mode, ToggleMode::KRISP);
    assert_eq!(obs.saves, 1);
    assert_eq!(port.snap().1, DiscordSuppressionMode::Krisp);
    assert!(
        obs.events
            .iter()
            .any(|e| matches!(e, AudioEvent::Status(s) if s.starts_with("Partial:")))
    );
    assert!(obs.events.iter().any(|e| matches!(
        e,
        AudioEvent::Balloon {
            severity: Severity::Warning,
            ..
        }
    )));

    let mut p2 = Port::new(Some(true), DiscordSuppressionMode::Standard);
    p2.fail_broadcast = true;
    p2.fail_discord = true;
    settings.last_mode = ToggleMode::BROADCAST;
    obs.saves = 0;
    c.toggle(&mut settings, &p2, &mut obs).await;
    assert_eq!(settings.last_mode, ToggleMode::BROADCAST);
    assert_eq!(obs.saves, 0);
}

#[tokio::test]
async fn game_rule_four_combinations() {
    for (b, k) in [(true, true), (true, false), (false, true), (false, false)] {
        let settings = game_settings(rule("game.exe", b, k));
        let port = Port::new(Some(false), DiscordSuppressionMode::None);
        let mut obs = Obs::default();
        let mut c = AudioCoordinator::default();
        c.poll_games(&settings, &port, &mut obs, ["game".to_string()])
            .await
            .unwrap();
        let (bc, dc, _, _) = port.snap();
        assert_eq!(bc, Some(b), "broadcast combination {b},{k}");
        let expected = if k {
            DiscordSuppressionMode::Krisp
        } else {
            DiscordSuppressionMode::None
        };
        assert_eq!(dc, expected, "discord combination {b},{k}");
    }
}

#[tokio::test]
async fn game_exit_restores_captured_discord_standard() {
    let settings = game_settings(rule("game.exe", true, true));
    let port = Port::new(Some(false), DiscordSuppressionMode::Standard);
    let mut obs = Obs::default();
    let mut c = AudioCoordinator::default();

    c.poll_games(&settings, &port, &mut obs, ["game".to_string()])
        .await
        .unwrap();
    assert_eq!(port.snap().1, DiscordSuppressionMode::Krisp);

    c.poll_games(&settings, &port, &mut obs, std::iter::empty::<String>())
        .await
        .unwrap();
    let (bc, dc, _, _) = port.snap();
    assert_eq!(bc, Some(false));
    assert_eq!(dc, DiscordSuppressionMode::Standard);
}

#[tokio::test]
async fn active_game_rule_is_not_reapplied() {
    let settings = game_settings(rule("game.exe", true, true));
    let port = Port::new(Some(false), DiscordSuppressionMode::None);
    let mut obs = Obs::default();
    let mut c = AudioCoordinator::default();

    c.poll_games(&settings, &port, &mut obs, ["game".to_string()])
        .await
        .unwrap();
    let (_, _, bc, dc) = port.snap();
    assert!(bc > 0 && dc > 0);

    c.poll_games(&settings, &port, &mut obs, ["game".to_string()])
        .await
        .unwrap();
    let (_, _, bc2, dc2) = port.snap();
    assert_eq!((bc, dc), (bc2, dc2));
}

#[tokio::test]
async fn accepting_settings_records_the_running_game_before_the_next_poll() {
    let settings = game_settings(rule("game.exe", true, true));
    let port = Port::new(Some(false), DiscordSuppressionMode::Standard);
    let mut observer = Obs::default();
    let mut audio = AudioCoordinator::default();

    audio
        .record_current_game(&settings, ["game".to_string()])
        .unwrap();
    audio
        .poll_games(&settings, &port, &mut observer, ["game".to_string()])
        .await
        .unwrap();
    assert_eq!(
        port.snap(),
        (Some(false), DiscordSuppressionMode::Standard, 0, 0)
    );

    audio
        .poll_games(&settings, &port, &mut observer, [])
        .await
        .unwrap();
    audio
        .poll_games(&settings, &port, &mut observer, ["game".to_string()])
        .await
        .unwrap();
    assert_eq!(port.snap().1, DiscordSuppressionMode::Krisp);
}
