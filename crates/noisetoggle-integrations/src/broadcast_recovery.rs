//! Authenticated NVIDIA Broadcast bridge readiness and live verification.

use std::future::Future;
use std::time::Duration;

use crate::broadcast_http::BroadcastHttp;

pub trait BroadcastLifecycle {
    fn start_hidden_if_missing(&self);
    fn restart_hidden(&self) -> impl Future<Output = ()> + Send;
}

const POLL_INTERVAL: Duration = Duration::from_millis(500);

async fn ensure_ready(bridge: &BroadcastHttp, process: &impl BroadcastLifecycle) -> bool {
    if bridge.ready().await {
        return true;
    }
    process.start_hidden_if_missing();
    for _ in 0..16 {
        tokio::time::sleep(POLL_INTERVAL).await;
        if bridge.ready().await {
            return true;
        }
    }
    false
}

async fn wait_for_live_state(bridge: &BroadcastHttp) -> bool {
    for _ in 0..20 {
        if bridge.read_state().await.is_some() {
            return true;
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
    false
}

pub async fn try_set_noise_removal(
    bridge: &BroadcastHttp,
    process: &impl BroadcastLifecycle,
    enabled: bool,
    log: impl Fn(&str),
) -> bool {
    let maximum_attempts = if enabled { 2 } else { 1 };
    for recovery_attempt in 1..=maximum_attempts {
        let can_retry = recovery_attempt < maximum_attempts;
        if !ensure_ready(bridge, process).await {
            if can_retry {
                log(
                    "NVIDIA Broadcast private bridge is not available while enabling; restarting Broadcast before retry.",
                );
                process.restart_hidden().await;
                continue;
            }
            log("NVIDIA Broadcast private bridge is not available; falling back to UI automation.");
            return false;
        }

        if !wait_for_live_state(bridge).await {
            if can_retry {
                log(
                    "NVIDIA Broadcast bridge is healthy but the live microphone effect is unavailable; restarting Broadcast before retry.",
                );
                process.restart_hidden().await;
                continue;
            }
            log(
                "NVIDIA Broadcast live microphone effect is unavailable; falling back to UI automation.",
            );
            return false;
        }

        for attempt in 1..=2 {
            match bridge.post_state(enabled).await {
                Ok(_) => {
                    tokio::time::sleep(POLL_INTERVAL).await;
                    let verified = bridge.read_state().await;
                    let last = match verified {
                        Some(true) => "on",
                        Some(false) => "off",
                        None => "unknown",
                    };
                    if verified == Some(enabled) {
                        log(&format!(
                            "NVIDIA Broadcast private bridge verified microphone noise removal is {last}."
                        ));
                        return true;
                    }
                    log(&format!(
                        "NVIDIA Broadcast private bridge changed state, but follow-up live verification returned {last}."
                    ));
                }
                Err(error) => log(&format!("NVIDIA Broadcast private bridge: {error}.")),
            }
            log(&format!(
                "NVIDIA Broadcast private bridge did not verify requested state on attempt {attempt}."
            ));
        }
        if can_retry {
            log(
                "NVIDIA Broadcast did not enable microphone noise removal; restarting Broadcast hidden and retrying once.",
            );
            process.restart_hidden().await;
        }
    }
    false
}
