use crate::{DomainError, Tracker, UnixMillis};

pub const SECOND: i64 = 1_000;
pub const MINUTE: i64 = 60 * SECOND;
pub const HOUR: i64 = 60 * MINUTE;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Boost {
    pub duration_ms: u64,
    pub extra: u32,
}

impl Boost {
    pub fn remaining(self, elapsed_ms: u64) -> u64 {
        if self.extra == 0 {
            return 0;
        }
        self.duration_ms.saturating_sub(elapsed_ms)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recurrence {
    turn_ms: u64,
    cycle_ms: u64,
}

impl Recurrence {
    pub fn new(turn_ms: u64, cycle_ms: u64) -> Result<Self, DomainError> {
        if turn_ms == 0 || turn_ms > cycle_ms {
            return Err(DomainError::Rules("invalid helper recurrence"));
        }
        Ok(Self { turn_ms, cycle_ms })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HelperWork {
    pub active_ms: u64,
    pub cooldown_ms: u64,
    pub extra: Option<u32>,
    pub recurrence: Option<Recurrence>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperStatus {
    Working(u64),
    Resting(u64),
    Free,
}

impl HelperWork {
    fn phase_start(self) -> u64 {
        self.active_ms.max(self.cooldown_ms)
    }

    pub fn active_time(self, elapsed: u64) -> u64 {
        let initial = elapsed.min(self.active_ms);
        self.recurrence.map_or(initial, |cycle| {
            let z = elapsed.saturating_sub(self.phase_start());
            initial + (z / cycle.cycle_ms) * cycle.turn_ms + (z % cycle.cycle_ms).min(cycle.turn_ms)
        })
    }

    pub fn status(self, elapsed: u64, target_finished: bool) -> HelperStatus {
        if elapsed < self.active_ms && !target_finished {
            return HelperStatus::Working(self.active_ms - elapsed);
        }
        let start = self.phase_start();
        if let Some(cycle) = self.recurrence.filter(|_| !target_finished) {
            if elapsed >= start {
                let offset = (elapsed - start) % cycle.cycle_ms;
                return if offset < cycle.turn_ms {
                    HelperStatus::Working(cycle.turn_ms - offset)
                } else {
                    HelperStatus::Resting(cycle.cycle_ms - offset)
                };
            }
        }
        if elapsed < self.cooldown_ms {
            HelperStatus::Resting(self.cooldown_ms - elapsed)
        } else {
            HelperStatus::Free
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Projection {
    pub captured_at: UnixMillis,
    pub nominal_ms: u64,
    pub potion: Boost,
    pub snack: Boost,
    pub helper: HelperWork,
}

impl Projection {
    pub fn elapsed(self, now: UnixMillis) -> u64 {
        now.0.saturating_sub(self.captured_at.0).max(0) as u64
    }

    pub fn work(self, elapsed: u64) -> u128 {
        u128::from(elapsed)
            + u128::from(elapsed.min(self.potion.duration_ms)) * u128::from(self.potion.extra)
            + u128::from(elapsed.min(self.snack.duration_ms)) * u128::from(self.snack.extra)
            + u128::from(self.helper.active_time(elapsed))
                * u128::from(self.helper.extra.unwrap_or_default())
    }

    pub fn expected(self, now: UnixMillis) -> i128 {
        i128::from(self.nominal_ms) - self.work(self.elapsed(now)) as i128
    }

    pub fn finish(self) -> Result<UnixMillis, DomainError> {
        let mut low = 0;
        let mut high = self.nominal_ms;
        while low < high {
            let mid = low + (high - low) / 2;
            if self.work(mid) < u128::from(self.nominal_ms) {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        i64::try_from(i128::from(self.captured_at.0) + i128::from(low))
            .map(UnixMillis)
            .map_err(|_| DomainError::Overflow)
    }
}

pub fn quick_timer(now: UnixMillis, input: &str) -> Result<Option<UnixMillis>, DomainError> {
    quick_timer_with_limit(now, input, 23 * HOUR)
}

pub fn quick_timer_for(
    tracker: Tracker,
    now: UnixMillis,
    input: &str,
) -> Result<Option<UnixMillis>, DomainError> {
    if tracker != Tracker::Star {
        return quick_timer(now, input);
    }
    let limit = 23 * HOUR + 59 * MINUTE;
    if let Some((hours, minutes)) = input.split_once('.') {
        if hours.is_empty()
            || hours.len() > 2
            || !hours.bytes().all(|byte| byte.is_ascii_digit())
            || minutes.len() != 2
            || !minutes.bytes().all(|byte| byte.is_ascii_digit())
            || minutes > "59"
        {
            return Err(DomainError::QuickTimer);
        }
        quick_timer_with_limit(now, &format!("{hours}{minutes}"), limit)
    } else {
        quick_timer_with_limit(now, input, limit)
    }
}

fn quick_timer_with_limit(
    now: UnixMillis,
    input: &str,
    limit: i64,
) -> Result<Option<UnixMillis>, DomainError> {
    if input.is_empty() {
        return Ok(None);
    }
    if input.len() > 4 || !input.bytes().all(|b| b.is_ascii_digit()) {
        return Err(DomainError::QuickTimer);
    }
    let value = input.parse::<i64>().map_err(|_| DomainError::QuickTimer)?;
    let duration = value / 100 * HOUR + value % 100 * MINUTE;
    if duration > limit {
        return Err(DomainError::QuickTimer);
    }
    deadline(now, duration).map(Some)
}

pub fn quick_timer_23h(now: UnixMillis) -> Result<UnixMillis, DomainError> {
    deadline(now, 23 * HOUR)
}

pub(crate) fn deadline(now: UnixMillis, duration: i64) -> Result<UnixMillis, DomainError> {
    now.0
        .checked_add(duration)
        .map(UnixMillis)
        .ok_or(DomainError::Overflow)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpgradeTime {
    Remaining(u64),
    AwaitingConfirmation,
    Idle(u64),
}

pub fn upgrade_time(finish: UnixMillis, now: UnixMillis, grouped: bool) -> UpgradeTime {
    if finish > now {
        UpgradeTime::Remaining(finish.0.abs_diff(now.0))
    } else if grouped {
        UpgradeTime::AwaitingConfirmation
    } else {
        UpgradeTime::Idle(now.0.abs_diff(finish.0))
    }
}
