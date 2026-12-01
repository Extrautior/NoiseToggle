use std::fmt;
use std::path::Path;

use crate::wave_client::WaveLinkClient;
use crate::wave_codec::{WaveChannel, WaveLinkState, WaveMix};
use crate::wave_discovery::candidate_ports;
use noisetoggle_config::{WaveLinkSettings, ordinal_ignore_case_eq};

pub struct StartedWaveLink {
    pub client: WaveLinkClient,
    pub port: u16,
    pub mix: WaveMix,
    pub all_channels: Vec<WaveChannel>,
    pub channels: Vec<WaveChannel>,
}

#[derive(Debug)]
pub enum WaveLinkStartError {
    EndpointNotFound,
    Connect(String),
    State(String),
    MixNotFound(String),
    ChannelsNotFound,
}

impl fmt::Display for WaveLinkStartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EndpointNotFound => f.write_str("Wave Link websocket endpoint was not found."),
            Self::Connect(message) => f.write_str(message),
            Self::State(message) => f.write_str(message),
            Self::MixNotFound(name) => {
                write!(f, "Wave Link mix '{name}' was not found.")
            }
            Self::ChannelsNotFound => {
                f.write_str("None of the configured Wave Link channels exist.")
            }
        }
    }
}

impl std::error::Error for WaveLinkStartError {}

pub async fn start_async(
    settings: &WaveLinkSettings,
    local_appdata: &Path,
) -> Result<StartedWaveLink, WaveLinkStartError> {
    let mut connected = None;
    let mut last_error = None;

    for port in candidate_ports(local_appdata, settings.port) {
        match WaveLinkClient::connect(&settings.host, port).await {
            Ok(candidate) => {
                connected = Some((candidate, port));
                break;
            }
            Err(error) => {
                last_error = Some(error.to_string());
            }
        }
    }

    let (client, port) = connected.ok_or_else(|| {
        last_error
            .map(WaveLinkStartError::Connect)
            .unwrap_or(WaveLinkStartError::EndpointNotFound)
    })?;

    let state = client
        .get_state()
        .await
        .map_err(|error| WaveLinkStartError::State(error.to_string()))?;

    let WaveLinkState { mixes, channels } = state;

    let mix = mixes
        .into_iter()
        .find(|item| ordinal_ignore_case_eq(&item.name, &settings.mix))
        .ok_or_else(|| WaveLinkStartError::MixNotFound(settings.mix.clone()))?;

    let all_channels = if settings.channels.is_empty() {
        channels
    } else {
        settings
            .channels
            .iter()
            .filter_map(|name| {
                channels
                    .iter()
                    .find(|channel| ordinal_ignore_case_eq(&channel.name, name))
                    .cloned()
            })
            .collect::<Vec<_>>()
    };

    if all_channels.is_empty() {
        return Err(WaveLinkStartError::ChannelsNotFound);
    }

    let channels = if settings.only_active_channels {
        Vec::new()
    } else {
        all_channels.clone()
    };

    Ok(StartedWaveLink {
        client,
        port,
        mix,
        all_channels,
        channels,
    })
}
