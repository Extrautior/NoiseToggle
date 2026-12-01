use std::time::{Duration, Instant};

pub const REFRESH_TICK: Duration = Duration::from_secs(5);
pub const REFRESH_FAILURES_BEFORE_RECONNECT: u32 = 3;
pub const BACKOFF_SECONDS: [u64; 5] = [5, 10, 20, 30, 60];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshTransition {
    Delayed { failures: u32, threshold: u32 },
    Lost { failures: u32 },
}

#[derive(Debug)]
pub struct WaveLinkLifecycle {
    retry_failures: u32,
    next_retry: Option<Instant>,
    refresh_failures: u32,
}

impl WaveLinkLifecycle {
    pub fn new() -> Self {
        Self {
            retry_failures: 0,
            next_retry: None,
            refresh_failures: 0,
        }
    }

    pub fn retry_failures(&self) -> u32 {
        self.retry_failures
    }

    pub fn due(&self, now: Instant) -> bool {
        self.next_retry.is_none_or(|at| now >= at)
    }

    /// Time remaining until the next scheduled reconnect, if a retry is
    /// pending. The owner waits on this instead of polling every tick while
    /// Wave Link is closed, so a backoff window costs no wakeups.
    pub fn until_due(&self, now: Instant) -> Option<Duration> {
        self.next_retry.map(|at| at.saturating_duration_since(now))
    }

    pub fn update_fail(&mut self, now: Instant) -> Duration {
        self.retry_failures = self.retry_failures.saturating_add(1);
        let index = (self.retry_failures as usize - 1).min(BACKOFF_SECONDS.len() - 1);
        let delay = Duration::from_secs(BACKOFF_SECONDS[index]);
        self.next_retry = Some(now + delay);
        delay
    }

    pub fn reset(&mut self) {
        self.retry_failures = 0;
        self.next_retry = None;
    }

    pub fn on_refresh_success(&mut self) -> u32 {
        let recovered = self.refresh_failures;
        self.refresh_failures = 0;
        recovered
    }

    pub fn on_refresh_timeout(&mut self) -> RefreshTransition {
        self.refresh_failures = self.refresh_failures.saturating_add(1);
        if self.refresh_failures < REFRESH_FAILURES_BEFORE_RECONNECT {
            RefreshTransition::Delayed {
                failures: self.refresh_failures,
                threshold: REFRESH_FAILURES_BEFORE_RECONNECT,
            }
        } else {
            RefreshTransition::Lost {
                failures: self.refresh_failures,
            }
        }
    }
}

impl Default for WaveLinkLifecycle {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_backoff_and_reset() {
        let mut life = WaveLinkLifecycle::new();
        let mut now = Instant::now();
        let expected = [5u64, 10, 20, 30, 60, 60];
        for (i, secs) in expected.into_iter().enumerate() {
            assert!(life.due(now));
            let delay = life.update_fail(now);
            assert_eq!(delay, Duration::from_secs(secs));
            assert!(!life.due(now + delay - Duration::from_millis(1)));
            now += delay;
            assert!(life.due(now));
            assert_eq!(life.retry_failures(), i as u32 + 1);
        }
        life.reset();
        assert_eq!(life.retry_failures(), 0);
        assert!(life.due(now));
    }

    #[test]
    fn until_due_reports_the_remaining_backoff_window() {
        let mut life = WaveLinkLifecycle::new();
        let now = Instant::now();
        assert_eq!(
            life.until_due(now),
            None,
            "nothing scheduled before a failure"
        );
        let delay = life.update_fail(now);
        assert_eq!(life.until_due(now), Some(delay));
        assert_eq!(life.until_due(now + delay / 2), Some(delay / 2));
        assert_eq!(
            life.until_due(now + delay + Duration::from_millis(5)),
            Some(Duration::ZERO),
            "an elapsed retry window reports zero, never negative"
        );
    }
    #[test]
    fn refresh_loss_at_threshold() {
        assert_eq!(REFRESH_TICK, Duration::from_secs(5));
        let mut life = WaveLinkLifecycle::new();
        for failures in 1..REFRESH_FAILURES_BEFORE_RECONNECT {
            assert_eq!(
                life.on_refresh_timeout(),
                RefreshTransition::Delayed {
                    failures,
                    threshold: REFRESH_FAILURES_BEFORE_RECONNECT
                }
            );
        }
        assert_eq!(
            life.on_refresh_timeout(),
            RefreshTransition::Lost {
                failures: REFRESH_FAILURES_BEFORE_RECONNECT
            }
        );
        assert_eq!(life.on_refresh_success(), REFRESH_FAILURES_BEFORE_RECONNECT);
        assert_eq!(life.on_refresh_success(), 0);
    }
}
