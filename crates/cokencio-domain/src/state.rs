use crate::{
    AuditContext, Capture, Catalog, DomainError, Drift, GameId, Identity, Level, Maintenance,
    Rules, Tag, Transition, TransitionKind, UnixMillis, Upgrade,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const MEDAL_SHOP_WEEK_MINUTES: u32 = 7 * 24 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tracker {
    Forge,
    Star,
    Clock,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Events {
    pub raid_done: bool,
    pub cg_done: bool,
    pub cg_claimed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trader_lab_week: Option<UnixMillis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trader_pets_week: Option<UnixMillis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raid_cycle: Option<UnixMillis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub games_cycle: Option<UnixMillis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rewards_cycle: Option<UnixMillis>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Version {
    pub edited_at_ms: i64,
    pub version: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Field {
    CustomName,
    Order,
    HideBB,
    HidePets,
    MuteAlerts,
    Tasks,
    Events,
    Trackers,
    MedalShop,
    BuildingInventory,
    UpgradeHistory,
    CompletedSlots,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LevelCount {
    pub level: Option<Level>,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InventoryRow {
    pub category: String,
    pub id: GameId,
    pub levels: Vec<LevelCount>,
}

impl InventoryRow {
    pub fn quantity(&self, level: Option<Level>) -> u64 {
        self.levels
            .iter()
            .find(|row| row.level == level)
            .map_or(0, |row| row.count)
    }

    pub fn total(&self) -> Result<u64, DomainError> {
        self.levels.iter().try_fold(0u64, |sum, row| {
            sum.checked_add(row.count).ok_or(DomainError::Overflow)
        })
    }

    fn set(&mut self, level: Option<Level>, count: u64) {
        self.levels.retain(|row| row.level != level);
        if count > 0 {
            self.levels.push(LevelCount { level, count });
            self.levels.sort_by_key(|row| row.level);
        }
    }

    pub fn move_copies(
        &mut self,
        from: Option<Level>,
        to: Option<Level>,
        count: u64,
        reserved: u64,
    ) -> Result<(), DomainError> {
        let source = self.quantity(from);
        if count == 0 || from == to || count > source.saturating_sub(reserved) {
            return Err(DomainError::Inventory);
        }
        let destination = self
            .quantity(to)
            .checked_add(count)
            .ok_or(DomainError::Overflow)?;
        self.set(from, source - count);
        self.set(to, destination);
        Ok(())
    }
}

pub fn capture_inventory(
    capture: &Capture,
    rules: &Rules,
) -> Result<Vec<InventoryRow>, DomainError> {
    let mut entries = BTreeMap::new();
    for category in &rules.inventory_categories {
        for record in capture.records(category)? {
            if record.cnt == 0 {
                return Err(DomainError::Capture("zero record count"));
            }
            if !rules.inventory_item_allowed(category, record.data)
                || !record.has_inventory_progress()
            {
                continue;
            }
            let row = entries
                .entry((category.clone(), record.data))
                .or_insert_with(|| InventoryRow {
                    category: category.clone(),
                    id: record.data,
                    levels: Vec::new(),
                });
            let count = row
                .quantity(record.lvl)
                .checked_add(record.cnt)
                .ok_or(DomainError::Overflow)?;
            row.set(record.lvl, count);
        }
    }
    let result: Vec<_> = entries.into_values().collect();
    for row in &result {
        row.total()?;
    }
    Ok(result)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Completion {
    pub id: Identity,
    pub observed_at: UnixMillis,
    pub estimated_at: UnixMillis,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Metadata {
    pub custom_name: String,
    pub order: u32,
    #[serde(rename = "hideBB")]
    pub hide_bb: bool,
    pub hide_pets: bool,
    pub mute_alerts: bool,
    pub tasks: Vec<String>,
    pub events: Events,
    pub trackers: BTreeMap<Tracker, UnixMillis>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clock_edited_at: Option<UnixMillis>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub medal_shop_at: Option<UnixMillis>,
    pub building_inventory: Vec<InventoryRow>,
    pub upgrade_history: Vec<Transition>,
    pub completed_slots: BTreeMap<String, Vec<Completion>>,
    pub sync_versions: BTreeMap<Field, Version>,
}

impl Default for Metadata {
    fn default() -> Self {
        Self {
            custom_name: String::new(),
            order: 999,
            hide_bb: false,
            hide_pets: false,
            mute_alerts: false,
            tasks: Vec::new(),
            events: Events::default(),
            trackers: BTreeMap::new(),
            clock_edited_at: None,
            medal_shop_at: None,
            building_inventory: Vec::new(),
            upgrade_history: Vec::new(),
            completed_slots: BTreeMap::new(),
            sync_versions: BTreeMap::new(),
        }
    }
}

fn canonical<T: Serialize>(value: &T) -> Result<String, DomainError> {
    serde_json::to_value(value)
        .map(|v| v.to_string())
        .map_err(|_| DomainError::Capture("invalid sync value"))
}

impl Metadata {
    fn bump(&mut self, field: Field, now: UnixMillis) -> Result<(), DomainError> {
        let entry = self.sync_versions.entry(field).or_default();
        entry.version = entry.version.checked_add(1).ok_or(DomainError::Overflow)?;
        entry.edited_at_ms = entry.edited_at_ms.max(now.0);
        Ok(())
    }

    pub fn merge(&self, remote: &Self) -> Result<Self, DomainError> {
        let mut result = self.clone();
        macro_rules! merge {
            ($key:ident, $field:ident $(, $paired:ident)?) => {{
                let key = Field::$key;
                let local = self.sync_versions.get(&key).copied().unwrap_or_default();
                let incoming = remote.sync_versions.get(&key).copied().unwrap_or_default();
                let incoming_wins = if incoming == local {
                    let order = canonical(&remote.$field)?.cmp(&canonical(&self.$field)?);
                    $(let order = order.then_with(|| remote.$paired.cmp(&self.$paired));)?
                    order.is_gt()
                } else {
                    incoming > local
                };
                if incoming_wins {
                    result.$field.clone_from(&remote.$field);
                    $(result.$paired.clone_from(&remote.$paired);)?
                }
                let version = local.max(incoming);
                if version == Version::default() {
                    result.sync_versions.remove(&key);
                } else {
                    result.sync_versions.insert(key, version);
                }
            }};
        }
        merge!(CustomName, custom_name);
        merge!(Order, order);
        merge!(HideBB, hide_bb);
        merge!(HidePets, hide_pets);
        merge!(MuteAlerts, mute_alerts);
        merge!(Tasks, tasks);
        merge!(Events, events);
        merge!(Trackers, trackers, clock_edited_at);
        merge!(MedalShop, medal_shop_at);
        merge!(BuildingInventory, building_inventory);
        merge!(UpgradeHistory, upgrade_history);
        merge!(CompletedSlots, completed_slots);
        Ok(result)
    }

    pub fn apply(&mut self, edit: Edit, now: UnixMillis) -> Result<(), DomainError> {
        let mut next = self.clone();
        let field = match edit {
            Edit::Name(name) => {
                next.custom_name = name;
                Field::CustomName
            }
            Edit::Order(order) => {
                next.order = order;
                Field::Order
            }
            Edit::HideBB(hide) => {
                next.hide_bb = hide;
                Field::HideBB
            }
            Edit::HidePets(hide) => {
                next.hide_pets = hide;
                Field::HidePets
            }
            Edit::MuteAlerts(mute) => {
                next.mute_alerts = mute;
                Field::MuteAlerts
            }
            Edit::AddTask(task) => {
                next.tasks.push(task);
                Field::Tasks
            }
            Edit::CompleteTask(index) => {
                if index >= next.tasks.len() {
                    return Err(DomainError::Missing);
                }
                next.tasks.remove(index);
                Field::Tasks
            }
            Edit::Events(events) => {
                next.events = events;
                Field::Events
            }
            Edit::Tracker(tracker, at) => {
                if tracker == Tracker::Clock {
                    next.clock_edited_at = Some(now);
                }
                if let Some(at) = at {
                    next.trackers.insert(tracker, at);
                } else {
                    next.trackers.remove(&tracker);
                }
                Field::Trackers
            }
            Edit::MedalShop(minutes) => {
                if minutes.is_some_and(|minutes| minutes > MEDAL_SHOP_WEEK_MINUTES) {
                    return Err(DomainError::QuickTimer);
                }
                next.medal_shop_at = minutes
                    .map(|minutes| crate::clock::deadline(now, i64::from(minutes) * crate::MINUTE))
                    .transpose()?;
                Field::MedalShop
            }
            Edit::Inventory(inventory) => {
                let mut ids = BTreeSet::new();
                for row in &inventory {
                    row.total()?;
                    let mut levels = BTreeSet::new();
                    if !ids.insert((&row.category, row.id))
                        || row
                            .levels
                            .iter()
                            .any(|l| l.count == 0 || !levels.insert(l.level))
                    {
                        return Err(DomainError::Inventory);
                    }
                }
                next.building_inventory = inventory;
                Field::BuildingInventory
            }
            Edit::Resolve { index, quantity } => {
                let row = next
                    .upgrade_history
                    .get_mut(index)
                    .ok_or(DomainError::Missing)?;
                if row.kind != TransitionKind::Uncertain
                    || quantity == 0
                    || quantity
                        > row
                            .unmatched_previous
                            .saturating_sub(row.manually_confirmed)
                {
                    return Err(DomainError::Inventory);
                }
                row.manually_confirmed += quantity;
                Field::UpgradeHistory
            }
            Edit::ClearHistory => {
                next.upgrade_history.clear();
                Field::UpgradeHistory
            }
        };
        next.bump(field, now)?;
        *self = next;
        Ok(())
    }
}

pub enum Edit {
    Name(String),
    Order(u32),
    HideBB(bool),
    HidePets(bool),
    MuteAlerts(bool),
    AddTask(String),
    CompleteTask(usize),
    Events(Events),
    Tracker(Tracker, Option<UnixMillis>),
    MedalShop(Option<u32>),
    Inventory(Vec<InventoryRow>),
    Resolve { index: usize, quantity: u64 },
    ClearHistory,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub capture: Capture,
    #[serde(flatten)]
    pub metadata: Metadata,
}

impl Account {
    pub fn display_name(&self) -> &str {
        if !self.metadata.custom_name.is_empty() {
            return &self.metadata.custom_name;
        }
        self.capture
            .raw_fields()
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .unwrap_or(self.capture.tag().as_str())
    }

    pub fn merge(&self, remote: &Self) -> Result<Self, DomainError> {
        if self.capture.tag() != remote.capture.tag() {
            return Err(DomainError::Capture("different accounts"));
        }
        let local_at = self.capture.captured_at();
        let incoming = remote.capture.captured_at();
        let capture = if incoming > local_at
            || (incoming == local_at && canonical(&remote.capture)? > canonical(&self.capture)?)
        {
            &remote.capture
        } else {
            &self.capture
        };
        Ok(Self {
            capture: capture.clone(),
            metadata: self.metadata.merge(&remote.metadata)?,
        })
    }

    pub fn tracker(
        &self,
        tracker: Tracker,
        rules: &Rules,
    ) -> Result<Option<UnixMillis>, DomainError> {
        if tracker == Tracker::Clock
            && !self
                .metadata
                .clock_edited_at
                .is_some_and(|edited| edited >= self.capture.captured_at())
        {
            if let Some(at) = self.capture.clock_cooldown(rules)? {
                return Ok(Some(at));
            }
        }
        Ok(self.metadata.trackers.get(&tracker).copied())
    }
}

pub struct InventoryCorrection {
    pub category: String,
    pub id: GameId,
    pub from: Option<Level>,
    pub to: Option<Level>,
    pub count: u64,
}

#[derive(Debug, Default)]
pub struct DomainState {
    corrections: BTreeMap<(Tag, UnixMillis), Vec<InventoryRow>>,
    accounts: BTreeMap<Tag, Account>,
    projections: BTreeMap<Tag, Vec<Upgrade>>,
    seen: BTreeSet<(Tag, Identity, UnixMillis)>,
    pub drifts: Vec<Drift>,
    session_notifications: Vec<(Tag, Completion)>,
    unread_notifications: usize,
    pub maintenance: Vec<Maintenance>,
}

impl DomainState {
    pub fn accounts(&self) -> &BTreeMap<Tag, Account> {
        &self.accounts
    }

    pub fn upgrades(&self, tag: &Tag) -> &[Upgrade] {
        self.projections.get(tag).map_or(&[], Vec::as_slice)
    }

    pub fn inventory(&self, tag: &Tag, rules: &Rules) -> Result<Vec<InventoryRow>, DomainError> {
        let account = self.accounts.get(tag).ok_or(DomainError::Missing)?;
        match self
            .corrections
            .get(&(tag.clone(), account.capture.captured_at()))
        {
            Some(rows) => Ok(rows.clone()),
            None => capture_inventory(&account.capture, rules),
        }
    }

    pub fn restore_inventory_adjustments(
        &mut self,
        tag: &Tag,
        rules: &Rules,
        adjustments: impl IntoIterator<Item = InventoryRow>,
    ) -> Result<(), DomainError> {
        let mut adjustments = adjustments.into_iter().peekable();
        if adjustments.peek().is_none() {
            return Ok(());
        }
        let mut rows = self.inventory(tag, rules)?;
        for adjustment in adjustments {
            if !rules.inventory_item_allowed(&adjustment.category, adjustment.id) {
                continue;
            }
            let Some(original) = rows
                .iter_mut()
                .find(|row| row.category == adjustment.category && row.id == adjustment.id)
            else {
                // Older captures can contain adjustments for entries that no longer qualify.
                continue;
            };
            if original.total()? != adjustment.total()? {
                return Err(DomainError::Inventory);
            }
            *original = adjustment;
        }
        let account = self.accounts.get(tag).ok_or(DomainError::Missing)?;
        self.corrections
            .insert((tag.clone(), account.capture.captured_at()), rows);
        Ok(())
    }

    pub fn correct_inventory(
        &mut self,
        tag: &Tag,
        rules: &Rules,
        correction: InventoryCorrection,
    ) -> Result<(), DomainError> {
        let mut rows = self.inventory(tag, rules)?;
        let row = rows
            .iter_mut()
            .find(|row| row.category == correction.category && row.id == correction.id)
            .ok_or(DomainError::Missing)?;
        let reserved = self
            .upgrades(tag)
            .iter()
            .filter(|upgrade| {
                upgrade.id.category == correction.category
                    && upgrade.id.path == [correction.id]
                    && upgrade.id.level == correction.from
            })
            .fold(0u64, |sum, upgrade| sum.saturating_add(upgrade.count));
        row.move_copies(correction.from, correction.to, correction.count, reserved)?;
        let account = self.accounts.get(tag).ok_or(DomainError::Missing)?;
        self.corrections
            .insert((tag.clone(), account.capture.captured_at()), rows);
        Ok(())
    }

    pub fn apply_edit(
        &mut self,
        tag: &Tag,
        edit: Edit,
        now: UnixMillis,
    ) -> Result<(), DomainError> {
        self.accounts
            .get_mut(tag)
            .ok_or(DomainError::Missing)?
            .metadata
            .apply(edit, now)
    }

    pub fn import(
        &mut self,
        capture: Capture,
        rules: &Rules,
        catalog: &Catalog,
        now: UnixMillis,
    ) -> Result<(), DomainError> {
        let tag = capture.tag().clone();
        let mut metadata = Metadata::default();
        if self
            .accounts
            .get(&tag)
            .is_some_and(|current| capture.captured_at() <= current.capture.captured_at())
        {
            return Err(DomainError::StaleCapture);
        }
        let projections = capture.upgrades(rules)?;
        capture_inventory(&capture, rules)?;
        capture.clock_cooldown(rules)?;
        if let Some(previous) = self.accounts.get(&tag) {
            metadata = previous.metadata.clone();
            let previous_inventory = self.inventory(&tag, rules)?;
            let context = AuditContext {
                rules,
                catalog,
                account_name: previous.display_name(),
                maintenance: &self.maintenance,
                recent_drifts: &self.drifts,
                previous_inventory: Some(&previous_inventory),
            };
            let comparison = context.compare(
                &previous.capture,
                &capture,
                self.upgrades(&tag),
                &projections,
            )?;
            for transition in comparison
                .transitions
                .iter()
                .filter(|event| event.kind == TransitionKind::Started)
            {
                if let Some(entries) = metadata.completed_slots.get_mut(&transition.id.group) {
                    let mut started = transition.count;
                    for entry in entries.iter_mut().rev() {
                        let used = started.min(entry.count);
                        entry.count -= used;
                        started -= used;
                    }
                    entries.retain(|entry| entry.count > 0);
                }
            }
            metadata
                .completed_slots
                .retain(|_, entries| !entries.is_empty());
            if metadata.completed_slots != previous.metadata.completed_slots {
                metadata.bump(Field::CompletedSlots, now)?;
            }
            if !comparison.transitions.is_empty() {
                metadata.bump(Field::UpgradeHistory, now)?;
                metadata.upgrade_history.extend(comparison.transitions);
                trim(&mut metadata.upgrade_history, 200);
            }
            self.drifts.extend(comparison.drifts);
            trim(&mut self.drifts, 50);
        }
        self.seen.retain(|(account, id, finish)| {
            account != &tag
                || projections
                    .iter()
                    .any(|upgrade| upgrade.id == *id && upgrade.finish == *finish)
        });
        self.accounts
            .insert(tag.clone(), Account { capture, metadata });
        self.projections.insert(tag, projections);
        Ok(())
    }

    pub fn merge_account(&mut self, remote: Account, rules: &Rules) -> Result<(), DomainError> {
        let tag = remote.capture.tag().clone();
        let account = match self.accounts.get(&tag) {
            Some(local) => local.merge(&remote)?,
            None => remote,
        };
        let projections = account.capture.upgrades(rules)?;
        capture_inventory(&account.capture, rules)?;
        account.capture.clock_cooldown(rules)?;
        self.accounts.insert(tag.clone(), account);
        self.projections.insert(tag, projections);
        Ok(())
    }

    pub fn reproject(&mut self, rules: &Rules) -> Result<(), DomainError> {
        self.projections = self
            .accounts
            .iter()
            .map(|(tag, account)| Ok((tag.clone(), account.capture.upgrades(rules)?)))
            .collect::<Result<_, DomainError>>()?;
        Ok(())
    }

    pub fn notifications(&self) -> &[(Tag, Completion)] {
        &self.session_notifications
    }

    pub fn unread_notifications(&self) -> usize {
        self.unread_notifications
    }

    pub fn mark_notifications_read(&mut self) {
        self.unread_notifications = 0;
    }

    pub fn alert_targets(&self, rules: &Rules) -> Result<Vec<crate::AlertTarget>, DomainError> {
        use crate::{AlertSource, AlertTarget};
        let mut targets = Vec::new();
        for (tag, account) in &self.accounts {
            for upgrade in self.upgrades(tag) {
                let group = rules
                    .groups
                    .get(&upgrade.id.group)
                    .ok_or(DomainError::Rules("missing group"))?;
                let element = canonical(&upgrade.id)?;
                targets.push(AlertTarget {
                    account: tag.clone(),
                    element,
                    source: if group.night_village {
                        AlertSource::NightUpgrade
                    } else {
                        AlertSource::MainUpgrade
                    },
                    due: upgrade.finish,
                });
            }
            for (tracker, source) in [
                (Tracker::Forge, AlertSource::Forge),
                (Tracker::Star, AlertSource::Star),
                (Tracker::Clock, AlertSource::Clock),
            ] {
                if let Some(due) = account.tracker(tracker, rules)? {
                    targets.push(AlertTarget {
                        account: tag.clone(),
                        element: canonical(&tracker)?,
                        source,
                        due,
                    });
                }
            }
            if let Some(due) = account.metadata.medal_shop_at {
                targets.push(AlertTarget {
                    account: tag.clone(),
                    element: String::new(),
                    source: AlertSource::MedalShop,
                    due,
                });
            }
            for (id, clock) in account.capture.helper_clocks()? {
                let captured_at = account.capture.captured_at();
                let duration = |clock: crate::HelperWork| {
                    i64::try_from(clock.active_ms.max(clock.cooldown_ms))
                        .map_err(|_| DomainError::Overflow)
                };
                let mut due = crate::clock::deadline(captured_at, duration(clock)?)?;
                for upgrade in self.upgrades(tag).iter().filter(|upgrade| {
                    rules
                        .groups
                        .get(&upgrade.id.group)
                        .is_some_and(|group| group.helper == Some(id))
                }) {
                    let helper = upgrade.projection.helper;
                    if helper.recurrence.is_some() {
                        due = due.max(upgrade.finish);
                    } else if helper.active_ms > 0 {
                        let end = crate::clock::deadline(captured_at, duration(helper)?)?;
                        due = due.max(end.min(upgrade.finish));
                    }
                }
                if due > captured_at {
                    targets.push(AlertTarget {
                        account: tag.clone(),
                        element: id.0.to_string(),
                        source: AlertSource::Helper,
                        due,
                    });
                }
            }
        }
        Ok(targets)
    }

    pub fn tick(
        &mut self,
        now: UnixMillis,
        rules: &Rules,
    ) -> Result<Vec<(Tag, Completion)>, DomainError> {
        let mut result = Vec::new();
        let mut updates = BTreeMap::new();
        for (tag, account) in &self.accounts {
            let mut metadata = account.metadata.clone();
            for upgrade in self.upgrades(tag).iter().filter(|u| u.finish <= now) {
                let identity = (tag.clone(), upgrade.id.clone(), upgrade.finish);
                if self.seen.contains(&identity)
                    || account
                        .metadata
                        .completed_slots
                        .get(&upgrade.id.group)
                        .is_some_and(|entries| {
                            entries.iter().any(|entry| {
                                entry.id == upgrade.id && entry.estimated_at == upgrade.finish
                            })
                        })
                {
                    continue;
                }
                if result
                    .iter()
                    .any(|(account, completion): &(Tag, Completion)| {
                        account == tag
                            && completion.id == upgrade.id
                            && completion.estimated_at == upgrade.finish
                    })
                {
                    continue;
                }
                let count = self
                    .upgrades(tag)
                    .iter()
                    .filter(|u| u.id == upgrade.id && u.finish == upgrade.finish)
                    .try_fold(0u64, |sum, u| {
                        sum.checked_add(u.count).ok_or(DomainError::Overflow)
                    })?;
                let completion = Completion {
                    id: upgrade.id.clone(),
                    observed_at: now,
                    estimated_at: upgrade.finish,
                    count,
                };
                let group = metadata
                    .completed_slots
                    .entry(upgrade.id.group.clone())
                    .or_default();
                group.push(completion.clone());
                group.sort_by_key(|entry| entry.estimated_at);
                let capacity = rules
                    .groups
                    .get(&upgrade.id.group)
                    .ok_or(DomainError::Rules("missing group"))?
                    .capacity;
                let mut remaining = capacity;
                for entry in group.iter_mut().rev() {
                    entry.count = entry.count.min(remaining);
                    remaining -= entry.count;
                }
                group.retain(|entry| entry.count > 0);
                result.push((tag.clone(), completion));
            }
            if metadata.completed_slots != account.metadata.completed_slots {
                metadata.bump(Field::CompletedSlots, now)?;
                updates.insert(tag.clone(), metadata);
            }
        }
        for (tag, metadata) in updates {
            if let Some(account) = self.accounts.get_mut(&tag) {
                account.metadata = metadata;
            }
        }
        self.seen.extend(result.iter().map(|(tag, completion)| {
            (tag.clone(), completion.id.clone(), completion.estimated_at)
        }));
        let previous = self.session_notifications.len();
        self.session_notifications.extend(
            result
                .iter()
                .filter(|(_, completion)| {
                    rules
                        .groups
                        .get(&completion.id.group)
                        .is_some_and(|group| !group.night_village)
                        && now.0.saturating_sub(completion.estimated_at.0) < 10 * crate::SECOND
                })
                .cloned(),
        );
        self.unread_notifications =
            (self.unread_notifications + self.session_notifications.len() - previous).min(50);
        trim(&mut self.session_notifications, 50);
        Ok(result)
    }
}

fn trim<T>(items: &mut Vec<T>, max: usize) {
    let remove = items.len().saturating_sub(max);
    items.drain(..remove);
}

pub fn available_slots(upgrades: &[Upgrade], group: &str, capacity: u64, now: UnixMillis) -> u64 {
    upgrades
        .iter()
        .filter(|u| u.id.group == group && u.finish > now)
        .fold(capacity, |free, u| free.saturating_sub(u.count))
}

#[derive(Debug, PartialEq, Eq)]
pub struct HeroProgress {
    pub id: GameId,
    pub current: Level,
    pub maximum: Level,
    pub difference: u32,
}

pub fn hero_progress(
    capture: &Capture,
    rules: &Rules,
) -> Result<Option<(Level, Vec<HeroProgress>)>, DomainError> {
    rules.validate()?;
    let Some(town_hall) = capture
        .records(&rules.town_hall_category)?
        .into_iter()
        .filter(|row| row.data == rules.town_hall)
        .filter_map(|row| row.lvl)
        .max()
    else {
        return Ok(None);
    };
    let Some(maxima) = rules.hero_maxima.get(&town_hall) else {
        return Ok(None);
    };
    let heroes = capture.records(&rules.hero_category)?;
    let progress = rules
        .hero_ids
        .iter()
        .zip(maxima)
        .map(|(&id, &maximum)| {
            let current = heroes
                .iter()
                .filter(|row| row.data == id)
                .filter_map(|row| row.lvl)
                .max()
                .unwrap_or(Level(0));
            HeroProgress {
                id,
                current,
                maximum,
                difference: maximum.0.saturating_sub(current.0),
            }
        })
        .collect();
    Ok(Some((town_hall, progress)))
}
