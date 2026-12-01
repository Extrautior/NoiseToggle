use crate::wave_codec::{WaveLinkState, channels, mixes, set_channel_params};
use crate::wave_wire::WaveWire;
use rust_decimal::Decimal;
use std::io;

pub struct WaveLinkClient {
    wire: WaveWire,
}

impl WaveLinkClient {
    pub async fn connect(host: &str, port: u16) -> io::Result<Self> {
        Ok(Self {
            wire: WaveWire::connect(host, port).await?,
        })
    }

    pub async fn get_state(&self) -> io::Result<WaveLinkState> {
        let channels_response = self.wire.request("getChannels", None).await?;
        let mixes_response = self.wire.request("getMixes", None).await?;
        Ok(WaveLinkState {
            channels: channels(channels_response)?,
            mixes: mixes(mixes_response)?,
        })
    }

    pub async fn set_channel_mix_level(
        &self,
        channel_id: &str,
        mix_id: &str,
        level: Decimal,
    ) -> io::Result<()> {
        let params = set_channel_params(channel_id, mix_id, level);
        self.wire.request("setChannel", Some(params)).await?;
        Ok(())
    }

    pub async fn close(self) {
        self.wire.close().await;
    }
}
