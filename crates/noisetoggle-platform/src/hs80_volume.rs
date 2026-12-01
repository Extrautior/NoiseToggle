//! Pure timing/state core for HS80 MAX endpoint volume restoration.
//! Caller owns HWND, timers (45/350/100 ms) and WASAPI; nothing here simulates hardware.

pub const RESTORE_DELAY_MS: u64 = 45;
pub const BURST_MS: u64 = 350;
pub const REPORT_LEAD_MS: u64 = 100;
pub const VOLUME_EPSILON: f32 = 0.0001;

/// Stands in for the `Guid` event context (empty == hardware/unknown origin).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RestoreTag(pub u128);
impl RestoreTag {
    pub const EMPTY: Self = Self(0);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(i8)]
pub enum Direction {
    Down = -1,
    Flat = 0,
    Up = 1,
}

impl Direction {
    pub fn from_delta(delta: f32) -> Self {
        if delta > 0.0 {
            Self::Up
        } else if delta < 0.0 {
            Self::Down
        } else {
            Self::Flat
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct TurnOutcome {
    pub post_restore: bool,
    pub start_restore_timer: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct NotificationOutcome {
    pub post_restore: bool,
}

/// Mirrors the `_volumeLock`-guarded fields of Hs80MaxWheel.
#[derive(Clone, Copy, Debug)]
pub struct Hs80MaxState {
    restore_tag: RestoreTag,
    last_volume: f32,
    volume_before_hardware_change: f32,
    last_hardware_direction: Direction,
    last_hardware_change: Option<u64>,
    burst_volume: f32,
    last_turn: Option<u64>,
    restore_posted: bool,
}

impl Hs80MaxState {
    pub fn initialize() -> Self {
        Self {
            restore_tag: RestoreTag::EMPTY,
            last_volume: 0.0,
            volume_before_hardware_change: 0.0,
            last_hardware_direction: Direction::Flat,
            last_hardware_change: None,
            burst_volume: 0.0,
            last_turn: None,
            restore_posted: false,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::initialize();
    }

    /// Equivalent of ReleaseEndpoint's lock block.
    pub fn reset_endpoint(&mut self) {
        self.last_hardware_change = None;
        self.last_turn = None;
    }

    pub fn restore_tag(&self) -> RestoreTag {
        self.restore_tag
    }

    pub fn set_restore_tag(&mut self, tag: RestoreTag) {
        self.restore_tag = tag;
    }

    pub fn connect_endpoint(&mut self, restore_tag: RestoreTag, current_volume: f32) {
        self.reset_endpoint();
        self.restore_tag = restore_tag;
        self.last_volume = current_volume;
    }

    pub fn endpoint_baseline(&self) -> f32 {
        self.last_volume
    }

    pub fn raw_hid_turn(&mut self, now: u64, direction: Direction) -> TurnOutcome {
        let hardware_step_already_applied = match self.last_hardware_change {
            Some(at) => {
                now.saturating_sub(at) <= REPORT_LEAD_MS
                    && self.last_hardware_direction == direction
            }
            None => false,
        };
        let starts_burst = match self.last_turn {
            None => true,
            Some(at) => now.saturating_sub(at) > BURST_MS,
        };
        if starts_burst {
            // Windows may apply the step before delivering WM_INPUT.
            self.burst_volume = if hardware_step_already_applied {
                self.volume_before_hardware_change
            } else {
                self.last_volume
            };
        }
        self.last_turn = Some(now);
        TurnOutcome {
            post_restore: hardware_step_already_applied,
            start_restore_timer: true,
        }
    }

    pub fn endpoint_notification(
        &mut self,
        now: u64,
        context: RestoreTag,
        master_volume: f32,
    ) -> NotificationOutcome {
        let mut restore = false;
        if context == RestoreTag::EMPTY && master_volume != self.last_volume {
            self.volume_before_hardware_change = self.last_volume;
            self.last_hardware_change = Some(now);
            self.last_hardware_direction = Direction::from_delta(master_volume - self.last_volume);
            restore = self
                .last_turn
                .is_some_and(|turn| now.saturating_sub(turn) <= BURST_MS);
        } else if context != self.restore_tag && master_volume != self.last_volume {
            // Honor deliberate endpoint volume changes made by another app.
            self.burst_volume = master_volume;
            self.last_hardware_change = None;
        }
        self.last_volume = master_volume;
        NotificationOutcome {
            post_restore: restore,
        }
    }

    /// `None` when no turn has been observed yet.
    pub fn restore_target(&self) -> Option<f32> {
        self.last_turn.map(|_| self.burst_volume)
    }

    pub fn should_apply(target: f32, current: f32) -> bool {
        (current - target).abs() > VOLUME_EPSILON
    }

    /// Single-shot gate; caller posts WM_RESTORE_VOLUME only when this returns true.
    pub fn try_begin_restore(&mut self) -> bool {
        if self.restore_posted {
            false
        } else {
            self.restore_posted = true;
            true
        }
    }

    /// PostMessage failed: release the gate for a later attempt.
    pub fn restore_post_failed(&mut self) {
        self.restore_posted = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardware_step_before_raw_input_restores_previous_volume() {
        let mut s = Hs80MaxState::initialize();
        assert!(
            !s.endpoint_notification(1_000, RestoreTag::EMPTY, 0.50)
                .post_restore
        );
        let turn = s.raw_hid_turn(1_050, Direction::Up);
        assert!(turn.post_restore && turn.start_restore_timer);
        assert_eq!(s.restore_target(), Some(0.0));
    }

    #[test]
    fn burst_keeps_target_across_turns_and_triggers_restore() {
        let mut s = Hs80MaxState::initialize();
        s.connect_endpoint(RestoreTag(3), 0.40);
        assert!(!s.raw_hid_turn(100, Direction::Up).post_restore);
        assert_eq!(s.restore_target(), Some(0.40));
        assert!(
            s.endpoint_notification(140, RestoreTag::EMPTY, 0.42)
                .post_restore
        );
        assert_eq!(s.restore_target(), Some(0.40));
        assert!(Hs80MaxState::should_apply(0.40, 0.42));
        assert!(!Hs80MaxState::should_apply(0.40, 0.40005));
    }

    #[test]
    fn foreign_change_rebaselines_and_no_restore_without_turn() {
        let mut s = Hs80MaxState::initialize();
        s.endpoint_notification(10, RestoreTag::EMPTY, 0.40);
        assert!(
            !s.endpoint_notification(20, RestoreTag(7), 0.65)
                .post_restore
        );
        assert!(
            !s.endpoint_notification(30, RestoreTag::EMPTY, 0.66)
                .post_restore
        );
        assert_eq!(s.restore_target(), None);
        assert!(s.try_begin_restore());
        assert!(!s.try_begin_restore());
        s.restore_post_failed();
        assert!(s.try_begin_restore());
        s.reset_endpoint();
        assert_eq!(s.restore_target(), None);
    }
}
