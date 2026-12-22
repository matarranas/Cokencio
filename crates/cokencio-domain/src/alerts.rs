use crate::{DomainError, Tag, UnixMillis, MINUTE, SECOND};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tone {
    Principal,
    Auxiliary,
    Helper,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AlertSource {
    MainUpgrade,
    NightUpgrade,
    Forge,
    Clock,
    Helper,
    Star,
    MedalShop,
}

impl AlertSource {
    fn tone(self) -> Option<Tone> {
        match self {
            Self::MainUpgrade => Some(Tone::Principal),
            Self::NightUpgrade | Self::Forge | Self::Clock | Self::MedalShop => {
                Some(Tone::Auxiliary)
            }
            Self::Helper => Some(Tone::Helper),
            Self::Star => None,
        }
    }

    fn expiry_window(self) -> i64 {
        match self {
            Self::Forge | Self::Clock => 15 * SECOND,
            _ => 10 * SECOND,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AlertTarget {
    pub account: Tag,
    pub element: String,
    pub source: AlertSource,
    pub due: UnixMillis,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Alert {
    pub scheduled: UnixMillis,
    pub target: AlertTarget,
    pub tone: Tone,
    pub warning_minutes: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertHistoryEntry {
    pub at: UnixMillis,
    pub target: AlertTarget,
    #[serde(default)]
    pub count: Option<u64>,
    pub warning_minutes: Option<u32>,
}

pub type AlertHistoryKey = (AlertTarget, Option<u32>);

impl AlertHistoryEntry {
    pub fn key(&self) -> AlertHistoryKey {
        (self.target.clone(), self.warning_minutes)
    }
}

pub fn schedule_alerts(
    targets: impl IntoIterator<Item = AlertTarget>,
    warning_minutes: &[u32],
) -> BTreeSet<Alert> {
    let mut result = BTreeSet::new();
    for target in targets {
        let Some(tone) = target.source.tone() else {
            continue;
        };
        if matches!(
            target.source,
            AlertSource::MainUpgrade | AlertSource::NightUpgrade
        ) {
            for &minutes in warning_minutes.iter().filter(|&&minutes| minutes > 0) {
                let scheduled = target.due.0.saturating_sub(i64::from(minutes) * MINUTE);
                result.insert(Alert {
                    scheduled: UnixMillis(scheduled),
                    target: target.clone(),
                    tone,
                    warning_minutes: Some(minutes),
                });
            }
        }
        result.insert(Alert {
            scheduled: target.due,
            target,
            tone,
            warning_minutes: None,
        });
    }
    result
}

#[derive(Debug, Default)]
pub struct AlertGate {
    consumed: BTreeSet<Alert>,
    pending: BTreeSet<Alert>,
    last_dispatched: Option<UnixMillis>,
}

impl AlertGate {
    pub fn dispatch(
        &mut self,
        schedule: &BTreeSet<Alert>,
        now: UnixMillis,
        interval_seconds: u8,
        muted: &BTreeSet<Tag>,
        mute_all: bool,
        pause_warnings: bool,
    ) -> Result<Vec<Alert>, DomainError> {
        if !(1..=5).contains(&interval_seconds) {
            return Err(DomainError::Rules("audio interval out of range"));
        }
        let audible = |alert: &Alert| {
            !mute_all
                && !muted.contains(&alert.target.account)
                && !(pause_warnings && alert.warning_minutes.is_some())
        };
        self.consumed.retain(|alert| schedule.contains(alert));
        self.pending
            .retain(|alert| schedule.contains(alert) && audible(alert));
        // After a delayed poll, keep only the latest eligible warning per target.
        let mut due: BTreeMap<&AlertTarget, &Alert> = BTreeMap::new();
        for alert in schedule.iter().take_while(|alert| alert.scheduled <= now) {
            if !self.consumed.insert(alert.clone()) || !audible(alert) {
                continue;
            }
            let eligible = if alert.warning_minutes.is_some() {
                now < alert.target.due
            } else {
                now.0.saturating_sub(alert.scheduled.0) < alert.target.source.expiry_window()
            };
            if eligible {
                due.insert(&alert.target, alert);
            }
        }
        for alert in due.into_values() {
            self.pending
                .retain(|previous| previous.target != alert.target);
            self.pending.insert(alert.clone());
        }
        self.pending
            .retain(|alert| alert.warning_minutes.is_none() || now < alert.target.due);
        if self.pending.is_empty()
            || self.last_dispatched.is_some_and(|last| {
                now.0.saturating_sub(last.0) < i64::from(interval_seconds) * SECOND
            })
        {
            return Ok(Vec::new());
        }
        self.last_dispatched = Some(now);
        Ok(std::mem::take(&mut self.pending).into_iter().collect())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventAvailability {
    pub raids: bool,
    pub clan_games: bool,
    pub claim_rewards: bool,
}

/// Receives the local calendar values from the platform (Monday = 1).
pub fn event_availability(weekday: u8, day: u8) -> EventAvailability {
    EventAvailability {
        raids: (5..=7).contains(&weekday),
        clan_games: (22..=28).contains(&day),
        claim_rewards: (29..=31).contains(&day) || (1..=2).contains(&day),
    }
}
