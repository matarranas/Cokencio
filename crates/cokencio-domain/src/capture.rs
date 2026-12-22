use crate::{
    Boost, DomainError, GameId, HelperWork, Level, Projection, Recurrence, UnixMillis, SECOND,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct Tag(String);

impl Tag {
    pub fn new(value: &str) -> Result<Self, DomainError> {
        let body = value.strip_prefix('#').unwrap_or(value);
        if body.is_empty() || !body.bytes().all(|c| c.is_ascii_alphanumeric()) {
            return Err(DomainError::Capture("invalid tag"));
        }
        Ok(Self(format!("#{}", body.to_ascii_uppercase())))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for Tag {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        Self::new(&String::deserialize(de)?).map_err(serde::de::Error::custom)
    }
}

fn timestamp<'de, D: Deserializer<'de>>(de: D) -> Result<i64, D::Error> {
    let value = Value::deserialize(de)?;
    let seconds = value.as_i64().or_else(|| {
        let text = value.as_str()?;
        (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse::<i64>().ok())
            .flatten()
    });
    seconds
        .filter(|s| (1..=9_007_199_254_740_991).contains(s))
        .ok_or_else(|| serde::de::Error::custom("invalid Unix timestamp in seconds"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Capture {
    pub(crate) tag: Tag,
    timestamp: i64,
    #[serde(flatten)]
    pub(crate) data: Map<String, Value>,
}

impl<'de> Deserialize<'de> for Capture {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Fields {
            tag: Tag,
            #[serde(deserialize_with = "timestamp")]
            timestamp: i64,
            #[serde(flatten)]
            data: Map<String, Value>,
        }
        let fields = Fields::deserialize(Value::Object(Map::deserialize(de)?))
            .map_err(serde::de::Error::custom)?;
        Ok(Self {
            tag: fields.tag,
            timestamp: fields.timestamp,
            data: fields.data,
        })
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rules {
    pub groups: BTreeMap<String, GroupRule>,
    pub resource_helper: GameId,
    pub boost_aliases: BTreeMap<String, String>,
    pub clock_cooldown: String,
    pub helper_turn_seconds: u64,
    pub helper_cycle_seconds: u64,
    pub town_hall: GameId,
    pub hero_ids: Vec<GameId>,
    pub hero_maxima: BTreeMap<Level, Vec<Level>>,
    #[serde(default)]
    pub hero_town_hall_colors: BTreeMap<Level, String>,
    #[serde(default)]
    pub catalog_groups: BTreeMap<u64, String>,
    #[serde(default)]
    pub catalog_hidden_families: BTreeSet<u64>,
    #[serde(default)]
    pub catalog_night_ids: BTreeSet<GameId>,
    #[serde(default)]
    pub catalog_primary_families: BTreeSet<u64>,
    #[serde(default)]
    pub building_groups: Vec<BuildingGroup>,
    pub inventory_categories: BTreeSet<String>,
    #[serde(default)]
    pub inventory_families: BTreeMap<String, u64>,
    #[serde(default)]
    pub inventory_exclusions: BTreeMap<String, BTreeSet<GameId>>,
    pub hero_category: String,
    pub town_hall_category: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BuildingGroup {
    pub label: String,
    pub ids: BTreeSet<GameId>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GroupRule {
    #[serde(default, rename = "nightVillage")]
    pub night_village: bool,
    pub capacity: u64,
    pub categories: Vec<String>,
    pub potion: Option<(String, u32)>,
    pub snack: Option<(String, u32)>,
    pub helper: Option<GameId>,
    #[serde(default)]
    pub maxima: BTreeMap<String, BTreeMap<GameId, UpgradeMaximum>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpgradeMaximum {
    pub level: Level,
    pub count: u64,
}

impl Rules {
    pub fn building_group(&self, id: GameId) -> (usize, &str) {
        self.building_groups
            .iter()
            .enumerate()
            .find(|(_, group)| group.ids.contains(&id))
            .map_or(
                (self.building_groups.len(), "Otros edificios"),
                |(index, group)| (index, group.label.as_str()),
            )
    }

    pub fn catalog_item_visible(&self, id: GameId) -> bool {
        !self.catalog_hidden_families.contains(&(id.0 / 1_000_000))
    }

    pub fn inventory_item_allowed(&self, category: &str, id: GameId) -> bool {
        let family = id.0 / 1_000_000;
        self.inventory_categories.contains(category)
            && self
                .inventory_families
                .get(category)
                .is_none_or(|&expected| family == 0 || family == expected)
            && !self
                .inventory_exclusions
                .get(category)
                .is_some_and(|items| items.contains(&id))
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        self.recurrence()?;
        let mut seen = BTreeSet::new();
        for group in self.groups.values() {
            if group.capacity == 0
                || group.categories.is_empty()
                || group.categories.iter().any(|name| !seen.insert(name))
                || group
                    .potion
                    .iter()
                    .chain(&group.snack)
                    .any(|(_, speed)| *speed < 1)
                || group.helper == Some(self.resource_helper)
                || (!group.maxima.is_empty()
                    && (!group.night_village
                        || group.maxima.len() != group.categories.len()
                        || group
                            .categories
                            .iter()
                            .any(|category| !group.maxima.contains_key(category))
                        || group.maxima.values().all(BTreeMap::is_empty)
                        || group
                            .maxima
                            .values()
                            .flat_map(BTreeMap::values)
                            .any(|entry| entry.count == 0 || entry.level.0 == 0)))
            {
                return Err(DomainError::Rules("invalid group"));
            }
        }
        if self.groups.is_empty()
            || self
                .hero_maxima
                .values()
                .any(|row| row.len() != self.hero_ids.len())
        {
            return Err(DomainError::Rules("invalid group or hero table"));
        }
        Ok(())
    }

    fn recurrence(&self) -> Result<Recurrence, DomainError> {
        Recurrence::new(
            ms(self.helper_turn_seconds)?,
            ms(self.helper_cycle_seconds)?,
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Identity {
    pub group: String,
    pub category: String,
    pub path: Vec<GameId>,
    pub level: Option<Level>,
    pub instance: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upgrade {
    pub id: Identity,
    pub count: u64,
    pub projection: Projection,
    pub finish: UnixMillis,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Record {
    pub(crate) data: GameId,
    pub(crate) lvl: Option<Level>,
    #[serde(default = "one")]
    pub(crate) cnt: u64,
    pub(crate) timer: Option<i64>,
    instance_id: Option<Value>,
    helper_timer: Option<i64>,
    timer_helper: Option<i64>,
    #[serde(default)]
    helper_recurrent: bool,
    #[serde(default)]
    types: Vec<Record>,
    #[serde(default)]
    modules: Vec<Record>,
}

impl Record {
    pub(crate) fn has_inventory_progress(&self) -> bool {
        self.lvl.is_some_and(|level| level.0 > 0)
            || self.timer.is_some_and(|time| time > 0)
            || !self.types.is_empty()
            || !self.modules.is_empty()
    }
}

fn one() -> u64 {
    1
}

#[derive(Debug, Deserialize)]
struct Helper {
    data: GameId,
    lvl: Option<Level>,
    helper_cooldown: Option<i64>,
    cooldown: Option<i64>,
    helper_timer: Option<i64>,
    timer: Option<i64>,
    active_timer: Option<i64>,
}

fn ms(seconds: u64) -> Result<u64, DomainError> {
    seconds
        .checked_mul(SECOND as u64)
        .ok_or(DomainError::Overflow)
}

fn duration(seconds: Option<i64>) -> Result<u64, DomainError> {
    ms(seconds.unwrap_or_default().max(0) as u64)
}

impl Capture {
    pub fn tag(&self) -> &Tag {
        &self.tag
    }

    pub fn captured_at(&self) -> UnixMillis {
        UnixMillis(self.timestamp * SECOND)
    }

    pub fn raw_fields(&self) -> &Map<String, Value> {
        &self.data
    }

    pub(crate) fn records(&self, category: &str) -> Result<Vec<Record>, DomainError> {
        self.collection(category)
    }

    fn collection<T: serde::de::DeserializeOwned>(&self, key: &str) -> Result<Vec<T>, DomainError> {
        let Some(value) = self.data.get(key) else {
            return Ok(Vec::new());
        };
        let records = value.as_array().ok_or_else(|| DomainError::CaptureField {
            field: key.to_owned(),
            reason: "expected an array".to_owned(),
        })?;
        records
            .iter()
            .enumerate()
            .map(|(index, record)| {
                T::deserialize(record).map_err(|error| DomainError::CaptureField {
                    field: format!("{key}[{index}]"),
                    reason: error.to_string(),
                })
            })
            .collect()
    }

    fn boost_duration(&self, key: &str, rules: &Rules) -> Result<u64, DomainError> {
        let Some(boosts) = self.data.get("boosts") else {
            return Ok(0);
        };
        let boosts = boosts
            .as_object()
            .ok_or_else(|| DomainError::CaptureField {
                field: "boosts".to_owned(),
                reason: "expected an object".to_owned(),
            })?;
        let value = boosts.get(key).or_else(|| {
            rules
                .boost_aliases
                .get(key)
                .and_then(|alias| boosts.get(alias))
        });
        match value {
            Some(value) => duration(Some(value.as_i64().ok_or_else(|| {
                DomainError::CaptureField {
                    field: format!("boosts.{key}"),
                    reason: "expected whole seconds".to_owned(),
                }
            })?)),
            None => Ok(0),
        }
    }

    pub fn clock_cooldown(&self, rules: &Rules) -> Result<Option<UnixMillis>, DomainError> {
        let remaining = self.boost_duration(&rules.clock_cooldown, rules)?;
        if remaining == 0 {
            return Ok(None);
        }
        let remaining = i64::try_from(remaining).map_err(|_| DomainError::Overflow)?;
        crate::clock::deadline(self.captured_at(), remaining).map(Some)
    }

    /// A group is complete only when the capture covers its configured maximum roster.
    pub fn group_at_maximum(&self, group: &GroupRule) -> Result<bool, DomainError> {
        if group.maxima.is_empty() {
            return Ok(false);
        }
        for category in &group.categories {
            let Some(expected) = group.maxima.get(category) else {
                return Ok(false);
            };
            let mut counts = BTreeMap::<GameId, u64>::new();
            for item in self.records(category)? {
                let Some(maximum) = expected.get(&item.data) else {
                    return Ok(false);
                };
                if item.lvl != Some(maximum.level)
                    || item.cnt == 0
                    || !item.types.is_empty()
                    || !item.modules.is_empty()
                {
                    return Ok(false);
                }
                let count = counts.entry(item.data).or_default();
                *count = count.checked_add(item.cnt).ok_or(DomainError::Overflow)?;
            }
            if expected
                .iter()
                .any(|(id, limit)| counts.get(id) != Some(&limit.count))
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn helper_clocks(&self) -> Result<BTreeMap<GameId, HelperWork>, DomainError> {
        self.collection::<Helper>("helpers")?
            .into_iter()
            .map(|helper| {
                Ok((
                    helper.data,
                    HelperWork {
                        active_ms: duration(
                            helper.helper_timer.or(helper.timer).or(helper.active_timer),
                        )?,
                        cooldown_ms: duration(helper.helper_cooldown.or(helper.cooldown))?,
                        extra: helper.lvl.map(|lvl| lvl.0),
                        recurrence: None,
                    },
                ))
            })
            .collect()
    }

    pub fn group_boosts(
        &self,
        group: &GroupRule,
        rules: &Rules,
    ) -> Result<[Boost; 2], DomainError> {
        let boost = |rule: &Option<(String, u32)>| -> Result<Boost, DomainError> {
            match rule {
                Some((key, speed)) => Ok(Boost {
                    duration_ms: self.boost_duration(key, rules)?,
                    extra: speed.saturating_sub(1),
                }),
                None => Ok(Boost::default()),
            }
        };
        Ok([boost(&group.potion)?, boost(&group.snack)?])
    }

    pub fn upgrades(&self, rules: &Rules) -> Result<Vec<Upgrade>, DomainError> {
        rules.validate()?;
        let helpers = self.helper_clocks()?;
        let recurrence = rules.recurrence()?;
        let mut result = Vec::new();
        for (name, group) in &rules.groups {
            let [potion, snack] = self.group_boosts(group, rules)?;
            for category in &group.categories {
                let context = UpgradeContext {
                    group: name,
                    category,
                    captured_at: self.captured_at(),
                    potion,
                    snack,
                    helper: group
                        .helper
                        .map(|id| helpers.get(&id).copied().unwrap_or_default()),
                    recurrence,
                };
                for record in self.records(category)? {
                    context.collect(record, &[], &mut result)?;
                }
            }
        }
        Ok(result)
    }
}

struct UpgradeContext<'a> {
    group: &'a str,
    category: &'a str,
    captured_at: UnixMillis,
    potion: Boost,
    snack: Boost,
    helper: Option<HelperWork>,
    recurrence: Recurrence,
}

impl UpgradeContext<'_> {
    fn collect(
        &self,
        record: Record,
        parent: &[GameId],
        output: &mut Vec<Upgrade>,
    ) -> Result<(), DomainError> {
        if record.cnt == 0 {
            return Err(DomainError::Capture("zero record count"));
        }
        let mut path = parent.to_vec();
        path.push(record.data);
        let nominal_ms = duration(record.timer)?;
        if nominal_ms > 0 {
            let mut helper = HelperWork::default();
            let active_ms = duration(record.helper_timer.or(record.timer_helper))?;
            if let Some(configured) = self
                .helper
                .filter(|_| active_ms > 0 || record.helper_recurrent)
            {
                helper = HelperWork {
                    active_ms,
                    recurrence: (record.helper_recurrent
                        && (active_ms > 0 || configured.cooldown_ms > 0))
                        .then_some(self.recurrence),
                    ..configured
                };
            }
            let projection = Projection {
                captured_at: self.captured_at,
                nominal_ms,
                potion: self.potion,
                snack: self.snack,
                helper,
            };
            output.push(Upgrade {
                id: Identity {
                    group: self.group.to_owned(),
                    category: self.category.to_owned(),
                    path: path.clone(),
                    level: record.lvl,
                    instance: record.instance_id.map(|id| id.to_string()),
                },
                count: record.cnt,
                finish: projection.finish()?,
                projection,
            });
        }
        for child in record.types.into_iter().chain(record.modules) {
            self.collect(child, &path, output)?;
        }
        Ok(())
    }
}
