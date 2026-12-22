use crate::{Error, Result};
use cokencio_domain::{Account, AlertTarget, Metadata, Rules, Tracker, UnixMillis, SECOND};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
pub struct Options {
    pub accounts: u32,
    pub rounds: u32,
    pub seed: u64,
    pub seconds: u32,
    pub stress: bool,
    pub potion: bool,
    pub food: bool,
    pub helper: bool,
    pub clock: bool,
    pub audio: bool,
    pub interval: u8,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            accounts: 50,
            rounds: 1,
            seed: 1,
            seconds: 12,
            stress: true,
            potion: true,
            food: true,
            helper: true,
            clock: true,
            audio: true,
            interval: 2,
        }
    }
}

impl Options {
    pub fn validate(self) -> Result<()> {
        if (1..=50).contains(&self.accounts)
            && (1..=50).contains(&self.rounds)
            && (8..=600).contains(&self.seconds)
            && (1..=5).contains(&self.interval)
        {
            return Ok(());
        }
        Err(Error::Platform(
            "Parámetros de prueba fuera de rango.".into(),
        ))
    }

    pub fn accounts(
        self,
        round: u32,
        run_id: u64,
        start: UnixMillis,
        rules: &Rules,
    ) -> Result<Vec<Account>> {
        let mut random = self.seed.wrapping_add(u64::from(round) << 32);
        let mut deadline = || {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            let offset = if self.stress {
                ((random >> 32) % u64::from((self.seconds - 2) / 2)) * 2
            } else {
                (random >> 32) % u64::from(self.seconds - 2)
            };
            3 + offset as i64
        };
        let start_seconds = start.0.div_euclid(SECOND);
        (1..=self.accounts)
            .map(|index| {
                let mut capture = Map::new();
                capture.insert("tag".into(), json!(format!("SIM{run_id:X}{index:02}")));
                capture.insert("name".into(), json!(format!("Prueba {index:02}")));
                capture.insert("timestamp".into(), json!(start_seconds));
                let mut helpers = BTreeMap::new();
                let mut boosts = Map::new();
                let mut ordinal = 0u64;
                for group in rules.groups.values() {
                    let Some(category) = group.categories.first() else {
                        continue;
                    };
                    let mut boost_extra = 0;
                    for modifier in [
                        group.potion.as_ref().filter(|_| {
                            if group.night_village {
                                self.clock
                            } else {
                                self.potion
                            }
                        }),
                        group.snack.as_ref().filter(|_| self.food),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        let (key, speed) = modifier;
                        boosts.insert(key.clone(), json!(self.seconds + 1));
                        boost_extra += i64::from(speed.saturating_sub(1));
                    }
                    let helper_until = deadline();
                    if let Some(id) = group.helper {
                        helpers.insert(
                            id,
                            json!({"data": id, "lvl": 2, "helper_cooldown": helper_until}),
                        );
                    }
                    let mut rows = Vec::new();
                    for slot in 0..group.capacity.min(12) {
                        ordinal += 1;
                        let end = deadline();
                        let helper_seconds = if self.helper && slot == 0 && group.helper.is_some() {
                            end.min(helper_until)
                        } else {
                            0
                        };
                        rows.push(json!({"data": 990_000_000 + ordinal, "lvl": 1,
                            "timer": end * (1 + boost_extra) + helper_seconds * 2,
                            "helper_timer": helper_seconds}));
                    }
                    capture.insert(category.clone(), Value::Array(rows));
                }
                helpers.insert(
                    rules.resource_helper,
                    json!({"data": rules.resource_helper, "lvl": 2,
                    "helper_cooldown": deadline()}),
                );
                capture.insert(
                    "helpers".into(),
                    json!(helpers.into_values().collect::<Vec<_>>()),
                );
                capture.insert("boosts".into(), Value::Object(boosts));
                let mut metadata = Metadata {
                    order: index,
                    ..Metadata::default()
                };
                for tracker in [Tracker::Forge, Tracker::Star, Tracker::Clock] {
                    metadata
                        .trackers
                        .insert(tracker, UnixMillis((start_seconds + deadline()) * SECOND));
                }
                Ok(Account {
                    capture: serde_json::from_value(Value::Object(capture))?,
                    metadata,
                })
            })
            .collect()
    }
}

#[derive(Clone, Default)]
pub struct Report {
    pub round: u32,
    pub rounds: u32,
    pub active: bool,
    pub expected: usize,
    pub received: usize,
    pub missing: usize,
    pub total_missing: usize,
    pub history_batch: usize,
    pub sound_batch: usize,
    pub max_poll_ms: u128,
    pub examples: Vec<String>,
}

#[derive(Default)]
pub struct Lab {
    pub options: Options,
    pub run_id: u64,
    pub report: Report,
    pub expected: BTreeSet<AlertTarget>,
    pub received: BTreeSet<AlertTarget>,
    pub settle_at: Option<UnixMillis>,
}
