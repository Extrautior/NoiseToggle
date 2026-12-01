//! Ports of `TrayAppContext.ApplyStatesAsync` and `TryRunStepAsync`.

use std::future::Future;
use std::time::Duration;

#[allow(unused_imports)]
use super::{AudioCoordinator, AudioEvent, AudioObserver, AudioPort};
use crate::DiscordSuppressionMode;

/// Port of `ApplyStatesAsync`: runs the two suppression steps in the original
/// order and returns the number of successful steps.
pub(super) async fn apply_states(
    port: &impl AudioPort,
    observer: &mut impl AudioObserver,
    broadcast_enabled: bool,
    krisp: bool,
    failures: &mut Vec<String>,
) -> usize {
    let mut successes = 0usize;
    let broadcast_name = port.broadcast_name();

    if krisp {
        if try_step(
            observer,
            broadcast_name,
            port.set_broadcast(broadcast_enabled),
            failures,
            30,
        )
        .await
        {
            successes += 1;
        }

        if try_step(
            observer,
            "Discord noise suppression",
            port.set_discord(DiscordSuppressionMode::Krisp),
            failures,
            5,
        )
        .await
        {
            successes += 1;
        }
    } else {
        if try_step(
            observer,
            "Discord noise suppression",
            port.set_discord(DiscordSuppressionMode::None),
            failures,
            5,
        )
        .await
        {
            successes += 1;
        }

        if try_step(
            observer,
            broadcast_name,
            port.set_broadcast(broadcast_enabled),
            failures,
            30,
        )
        .await
        {
            successes += 1;
        }
    }

    successes
}

/// Port of `TryRunStepAsync`: runs one step under a deadline, logging the
/// outcome and accumulating `"{name}: {message}"` on failure.
pub(super) async fn try_step(
    observer: &mut impl AudioObserver,
    name: &str,
    operation: impl Future<Output = Result<(), String>>,
    failures: &mut Vec<String>,
    timeout_secs: u64,
) -> bool {
    let outcome = match tokio::time::timeout(Duration::from_secs(timeout_secs), operation).await {
        Ok(result) => result,
        Err(_) => Err(format!("operation timed out after {timeout_secs}s")),
    };

    match outcome {
        Ok(()) => {
            observer.event(AudioEvent::Log {
                message: format!("{name} step succeeded."),
                error: None,
            });
            true
        }
        Err(message) => {
            observer.event(AudioEvent::Log {
                message: format!("{name} step failed."),
                error: Some(message.clone()),
            });
            failures.push(format!("{name}: {message}"));
            false
        }
    }
}
