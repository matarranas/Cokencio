use crate::{
    Capture, DomainError, GameId, Identity, Level, Rules, Tag, UnixMillis, Upgrade, MINUTE, SECOND,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const TOLERANCE: i128 = (2 * MINUTE) as i128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Maintenance {
    pub start: UnixMillis,
    pub end: UnixMillis,
}

impl Maintenance {
    pub fn new(start: UnixMillis, end: UnixMillis) -> Result<Self, DomainError> {
        if start >= end {
            return Err(DomainError::Maintenance);
        }
        Ok(Self { start, end })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Drift {
    pub account: Tag,
    pub account_name: String,
    pub upgrade_name: String,
    pub id: Identity,
    pub previous: UnixMillis,
    pub observed_at: UnixMillis,
    pub expected_ms: i128,
    pub observed_ms: i128,
    pub difference_ms: i128,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransitionKind {
    Started,
    Completed,
    Uncertain,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Transition {
    pub kind: TransitionKind,
    pub id: Identity,
    pub observed_at: UnixMillis,
    pub count: u64,
    pub unmatched_previous: u64,
    pub new_candidates: u64,
    pub manually_confirmed: u64,
}

#[derive(Debug, Default)]
pub struct Comparison {
    pub drifts: Vec<Drift>,
    pub transitions: Vec<Transition>,
}

type Balances = Vec<(i128, u64)>;
type Cohorts = BTreeMap<Identity, Balances>;

fn cohorts(upgrades: &[Upgrade], at: UnixMillis) -> Cohorts {
    let mut result = Cohorts::new();
    for upgrade in upgrades {
        result
            .entry(upgrade.id.clone())
            .or_default()
            .push((upgrade.projection.expected(at), upgrade.count));
    }
    result
}

fn count(balances: &[(i128, u64)]) -> Result<u64, DomainError> {
    balances.iter().try_fold(0u64, |total, (_, count)| {
        total.checked_add(*count).ok_or(DomainError::Overflow)
    })
}

fn unmatched(mut expected: Balances, mut observed: Balances) -> (Balances, Balances) {
    expected.sort_unstable();
    observed.sort_unstable();
    let mut i = 0;
    let mut j = 0;
    while i < expected.len() && j < observed.len() {
        let difference = expected[i].0 - observed[j].0;
        if expected[i].0 <= 0 || difference <= -TOLERANCE {
            i += 1;
        } else if difference >= TOLERANCE {
            j += 1;
        } else {
            let paired = expected[i].1.min(observed[j].1);
            expected[i].1 -= paired;
            observed[j].1 -= paired;
            i += usize::from(expected[i].1 == 0);
            j += usize::from(observed[j].1 == 0);
        }
    }
    expected.retain(|row| row.1 > 0);
    observed.retain(|row| row.1 > 0);
    (expected, observed)
}

pub type Catalog = BTreeMap<GameId, String>;

pub fn display_name(catalog: &Catalog, id: GameId) -> String {
    catalog
        .get(&id)
        .cloned()
        .unwrap_or_else(|| id.0.to_string())
}

pub struct AuditContext<'a> {
    pub rules: &'a Rules,
    pub catalog: &'a Catalog,
    pub account_name: &'a str,
    pub maintenance: &'a [Maintenance],
    pub recent_drifts: &'a [Drift],
    pub previous_inventory: Option<&'a [crate::InventoryRow]>,
}

impl AuditContext<'_> {
    pub fn compare(
        &self,
        old: &Capture,
        new: &Capture,
        old_upgrades: &[Upgrade],
        new_upgrades: &[Upgrade],
    ) -> Result<Comparison, DomainError> {
        if old.tag() != new.tag() {
            return Err(DomainError::Capture("different accounts"));
        }
        let previous = old.captured_at();
        let at = new.captured_at();
        if at <= previous {
            return Err(DomainError::StaleCapture);
        }
        let before = cohorts(old_upgrades, at);
        let after = cohorts(new_upgrades, at);
        let mut result = Comparison::default();
        let excluded = self
            .maintenance
            .iter()
            .any(|m| m.start < at && m.end > previous);
        let measure = !excluded && at.0 - previous.0 > 30 * SECOND;
        let mut measured = BTreeSet::new();
        let captured_inventory;
        let old_inventory = if let Some(rows) = self.previous_inventory {
            rows
        } else {
            captured_inventory = crate::capture_inventory(old, self.rules)?;
            &captured_inventory
        };
        let new_inventory = crate::capture_inventory(new, self.rules)?;
        let mut growth = level_growth(old_inventory, &new_inventory);
        for id in before
            .keys()
            .chain(after.keys().filter(|id| !before.contains_key(*id)))
        {
            let expected = before.get(id).cloned().unwrap_or_default();
            let observed = after.get(id).cloned().unwrap_or_default();
            let grouped = id.instance.is_none()
                && id.path.len() == 1
                && old_inventory.iter().chain(&new_inventory).any(|row| {
                    row.category == id.category
                        && id.path.first() == Some(&row.id)
                        && row.quantity(id.level) > 1
                });
            let unambiguous = !grouped && count(&expected)? == 1 && count(&observed)? == 1;
            let (expected, observed) = unmatched(expected, observed);
            let old_count = count(&expected)?;
            let new_count = count(&observed)?;
            let mut completed = 0;
            if let ([game_id], Some(level)) = (id.path.as_slice(), id.level) {
                if let Some(available) = growth.get_mut(&(id.category.clone(), *game_id, level)) {
                    completed = old_count.min(*available);
                    *available -= completed;
                }
            }
            if completed > 0 {
                result.transitions.push(transition(
                    id,
                    at,
                    TransitionKind::Completed,
                    completed,
                    0,
                    0,
                ));
            }
            let unresolved = old_count - completed;
            let mut drift_recorded = false;
            if measure
                && unambiguous
                && completed == 0
                && old_upgrades
                    .iter()
                    .find(|upgrade| &upgrade.id == id)
                    .zip(new_upgrades.iter().find(|upgrade| &upgrade.id == id))
                    .is_some_and(|(old, new)| comparable_acceleration(old, new, at))
            {
                if let ([(expected, _)], [(observed, _)], Some(game_id)) =
                    (expected.as_slice(), observed.as_slice(), id.path.last())
                {
                    let repeat = self.recent_drifts.iter().any(|d| {
                        &d.account == old.tag()
                            && &d.id == id
                            && at.0.saturating_sub(d.observed_at.0) < 5 * MINUTE
                    });
                    if *expected > 0 && (expected - observed).abs() >= TOLERANCE {
                        drift_recorded = true;
                        if !repeat && measured.insert(id) {
                            result.drifts.push(Drift {
                                account: old.tag().clone(),
                                account_name: self.account_name.to_owned(),
                                upgrade_name: display_name(self.catalog, *game_id),
                                id: id.clone(),
                                previous,
                                observed_at: at,
                                expected_ms: *expected,
                                observed_ms: *observed,
                                difference_ms: expected - observed,
                            });
                        }
                    }
                }
            }
            if unresolved == 0 && new_count > 0 {
                result.transitions.push(transition(
                    id,
                    at,
                    TransitionKind::Started,
                    new_count,
                    0,
                    new_count,
                ));
            } else if unresolved > 0 && !drift_recorded {
                result.transitions.push(transition(
                    id,
                    at,
                    TransitionKind::Uncertain,
                    unresolved,
                    unresolved,
                    new_count,
                ));
            }
        }
        Ok(result)
    }
}

fn comparable_acceleration(old: &Upgrade, new: &Upgrade, at: UnixMillis) -> bool {
    let elapsed = old.projection.elapsed(at);
    let clock_tolerance = 2 * SECOND as u64;
    for (before, after) in [
        (old.projection.potion, new.projection.potion),
        (old.projection.snack, new.projection.snack),
    ] {
        if before.extra != after.extra
            || before.remaining(elapsed).abs_diff(after.remaining(0)) > clock_tolerance
        {
            return false;
        }
    }
    let before = old.projection.helper;
    let after = new.projection.helper;
    let relevant = before.active_ms > 0
        || after.active_ms > 0
        || before.recurrence.is_some()
        || after.recurrence.is_some();
    if !relevant {
        return true;
    }
    use crate::HelperStatus;
    match (before.status(elapsed, false), after.status(0, false)) {
        (HelperStatus::Working(left), HelperStatus::Working(right))
        | (HelperStatus::Resting(left), HelperStatus::Resting(right)) => {
            before.extra == after.extra && left.abs_diff(right) <= clock_tolerance
        }
        (HelperStatus::Free, HelperStatus::Free) => true,
        _ => false,
    }
}

fn level_growth(
    old: &[crate::InventoryRow],
    new: &[crate::InventoryRow],
) -> BTreeMap<(String, GameId, Level), u64> {
    let mut growth = BTreeMap::new();
    for row in new {
        let previous = old
            .iter()
            .find(|entry| entry.category == row.category && entry.id == row.id);
        for level in &row.levels {
            if let Some(prior) = level
                .level
                .and_then(|level| level.0.checked_sub(1))
                .map(Level)
            {
                let before = previous.map_or(0, |entry| entry.quantity(level.level));
                growth.insert(
                    (row.category.clone(), row.id, prior),
                    level.count.saturating_sub(before),
                );
            }
        }
    }
    growth
}

fn transition(
    id: &Identity,
    at: UnixMillis,
    kind: TransitionKind,
    count: u64,
    unmatched_previous: u64,
    new_candidates: u64,
) -> Transition {
    Transition {
        kind,
        id: id.clone(),
        observed_at: at,
        count,
        unmatched_previous,
        new_candidates,
        manually_confirmed: 0,
    }
}
