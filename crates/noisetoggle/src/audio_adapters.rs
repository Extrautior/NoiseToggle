//! Windows implementation of the audio integration ports.

use std::path::PathBuf;

use noisetoggle_config::{AppLog, AppSettings};
use noisetoggle_core::{DiscordSuppressionMode, audio::AudioPort};
use noisetoggle_integrations::{
    broadcast_http::BroadcastHttp, broadcast_persisted, broadcast_recovery::try_set_noise_removal,
    discord::DiscordClient, icue::IcueClient,
};

use crate::broadcast_lifecycle::WindowsBroadcast;
use crate::session::Session;

/// Live Windows audio integration for NVIDIA Broadcast, iCUE and Discord.
pub struct WindowsAudioPort {
    name: &'static str,
    use_icue: bool,
    bridge: BroadcastHttp,
    process: WindowsBroadcast,
    persisted: PathBuf,
    icue: IcueClient,
    discord: DiscordClient,
    log: AppLog,
}

impl WindowsAudioPort {
    /// Builds the port from a snapshot of `AppSettings` and the open session.
    pub fn new(settings: &AppSettings, session: &Session) -> Self {
        let log = session.log.clone();
        Self {
            name: if settings.use_icue_broadcast {
                "iCUE Noise Removal"
            } else {
                "NVIDIA Broadcast"
            },
            use_icue: settings.use_icue_broadcast,
            bridge: BroadcastHttp::new(
                settings.broadcast_bridge_port,
                settings.bridge_token.clone(),
            ),
            process: WindowsBroadcast::new(log.clone()),
            persisted: session
                .roaming
                .join("nvidia-broadcast")
                .join("AppSetting.json"),
            icue: IcueClient::new(session.roaming.clone()),
            discord: DiscordClient::new(settings.bridge_port, settings.bridge_token.clone()),
            log,
        }
    }
}

impl AudioPort for WindowsAudioPort {
    fn broadcast_name(&self) -> &str {
        self.name
    }

    async fn broadcast_state(&self) -> Result<Option<bool>, String> {
        if self.use_icue {
            return self
                .icue
                .get_noise_removal_state()
                .await
                .map_err(|error| error.to_string());
        }

        if let Some(live) = self.bridge.read_state().await {
            return Ok(Some(live));
        }

        Ok(broadcast_persisted::read_state(&self.persisted))
    }

    async fn set_broadcast(&self, enabled: bool) -> Result<(), String> {
        if self.use_icue {
            return self
                .icue
                .set_noise_removal(enabled)
                .await
                .map_err(|error| error.to_string());
        }

        let log = &self.log;
        let bridged = try_set_noise_removal(&self.bridge, &self.process, enabled, |message| {
            log.info(message);
        })
        .await;

        if let Err(error) = broadcast_persisted::save_desired_state(&self.persisted, enabled) {
            log.error(
                "Could not write NVIDIA Broadcast settings file.",
                Some(&error),
            );
        }
        if bridged {
            return Ok(());
        }

        self.process.set_noise_removal_ui(enabled).await
    }

    async fn discord_mode(&self) -> Result<DiscordSuppressionMode, String> {
        self.discord
            .get_suppression_mode()
            .await
            .map_err(|error| error.to_string())
    }

    async fn set_discord(&self, mode: DiscordSuppressionMode) -> Result<(), String> {
        self.discord
            .set_suppression_mode(mode)
            .await
            .map_err(|error| error.to_string())
    }
}
