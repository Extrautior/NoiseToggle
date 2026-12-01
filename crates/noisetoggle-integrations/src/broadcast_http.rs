//! Pinned port of NoiseToggle v0.1.19 `BroadcastBridgeClient` HTTP transactions.
//!
//! Ported surface only: bearer auth against `http://127.0.0.1:{port}/noisetoggle/v1`
//! with per-request timeouts (health 2 s, read 3 s, write 15 s). Broadcast process
//! restart, retry/recovery loops and follow-up live re-verification are the
//! controller's responsibility and are not implemented here.

use std::fmt;
use std::time::Duration;

use reqwest::Client;
use serde::{Deserialize, Serialize};

const ROUTE_ROOT: &str = "/noisetoggle/v1";
const HEALTH_ROUTE: &str = "health";
const STATE_ROUTE: &str = "microphone-noise-removal";
const HEALTH_TIMEOUT: Duration = Duration::from_secs(2);
const READ_TIMEOUT: Duration = Duration::from_secs(3);
const POST_TIMEOUT: Duration = Duration::from_secs(15);

/// `BroadcastBridgeResponse`: `Ok` defaults to false, remaining fields nullable.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct BridgeResponse {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct WriteRequest {
    enabled: bool,
}

#[derive(Debug)]
pub enum BridgeHttpError {
    Transport(String),
    Decode(String),
    Status { status: u16, body: BridgeResponse },
    Unverified(BridgeResponse),
}

impl fmt::Display for BridgeHttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(msg) => write!(f, "bridge transport error: {msg}"),
            Self::Decode(msg) => write!(f, "bridge response decode error: {msg}"),
            Self::Status { status, body } => write!(
                f,
                "bridge returned HTTP {status} ({})",
                body.error.as_deref().unwrap_or("no bridge error body")
            ),
            Self::Unverified(body) => write!(
                f,
                "bridge returned an unverified state ({})",
                body.error.as_deref().unwrap_or("state mismatch")
            ),
        }
    }
}

impl std::error::Error for BridgeHttpError {}

pub struct BroadcastHttp {
    client: Client,
    base: String,
    token: String,
}

impl BroadcastHttp {
    pub fn new(port: i32, token: String) -> Self {
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("loopback bridge client");
        Self {
            client,
            base: format!("http://127.0.0.1:{port}{ROUTE_ROOT}"),
            token,
        }
    }

    pub async fn ready(&self) -> bool {
        self.client
            .get(self.uri(HEALTH_ROUTE))
            .bearer_auth(&self.token)
            .timeout(HEALTH_TIMEOUT)
            .send()
            .await
            .map(|response| response.status().is_success())
            .unwrap_or(false)
    }

    pub async fn read_state(&self) -> Option<bool> {
        if !self.ready().await {
            return None;
        }
        self.fetch_state().await.ok().flatten()
    }

    pub async fn post_state(&self, enabled: bool) -> Result<BridgeResponse, BridgeHttpError> {
        let response = self
            .client
            .post(self.uri(STATE_ROUTE))
            .bearer_auth(&self.token)
            .json(&WriteRequest { enabled })
            .timeout(POST_TIMEOUT)
            .send()
            .await
            .map_err(transport)?;
        let status = response.status();
        let body = response
            .json::<Option<BridgeResponse>>()
            .await
            .map_err(decode)?
            .unwrap_or_default();
        if !status.is_success() {
            return Err(BridgeHttpError::Status {
                status: status.as_u16(),
                body,
            });
        }
        if !body.ok || body.enabled != Some(enabled) {
            return Err(BridgeHttpError::Unverified(body));
        }
        Ok(body)
    }

    async fn fetch_state(&self) -> Result<Option<bool>, BridgeHttpError> {
        let response = self
            .client
            .get(self.uri(STATE_ROUTE))
            .bearer_auth(&self.token)
            .timeout(READ_TIMEOUT)
            .send()
            .await
            .map_err(transport)?;
        if !response.status().is_success() {
            return Ok(None);
        }
        let body: Option<BridgeResponse> = response.json().await.map_err(decode)?;
        Ok(body.filter(|body| body.ok).and_then(|body| body.enabled))
    }

    fn uri(&self, route: &str) -> String {
        format!("{}/{}", self.base, route)
    }
}

fn transport(error: reqwest::Error) -> BridgeHttpError {
    BridgeHttpError::Transport(error.to_string())
}

fn decode(error: reqwest::Error) -> BridgeHttpError {
    BridgeHttpError::Decode(error.to_string())
}
