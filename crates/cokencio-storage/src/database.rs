use crate::{files, Error, Result};
use cokencio_domain::{
    Account, AlertHistoryEntry, AlertHistoryKey, Capture, Catalog, Completion, DomainState, Drift,
    Edit, GameId, InventoryCorrection, InventoryRow, Maintenance, Metadata, Rules, Tag, UnixMillis,
};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::Duration,
};

const SCHEMA: i64 = 6;
const BACKUP_FORMAT: u32 = 1;
const MIGRATIONS: [&str; SCHEMA as usize] = [
    "CREATE TABLE accounts (
        tag TEXT PRIMARY KEY, captured_at INTEGER NOT NULL, capture TEXT NOT NULL, metadata TEXT NOT NULL
     );
     CREATE TABLE upgrade_history (
        tag TEXT NOT NULL REFERENCES accounts(tag) ON DELETE CASCADE,
        ordinal INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(tag, ordinal)
     );
     CREATE TABLE completed_slots (
        tag TEXT NOT NULL REFERENCES accounts(tag) ON DELETE CASCADE,
        group_id TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(tag, group_id)
     );
     CREATE TABLE building_inventory (
        tag TEXT NOT NULL REFERENCES accounts(tag) ON DELETE CASCADE,
        category TEXT NOT NULL, game_id TEXT NOT NULL, ordinal INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(tag, category, game_id)
     );
     CREATE TABLE inventory_adjustments (
        tag TEXT NOT NULL REFERENCES accounts(tag) ON DELETE CASCADE,
        captured_at INTEGER NOT NULL, category TEXT NOT NULL, game_id TEXT NOT NULL, body TEXT NOT NULL,
        PRIMARY KEY(tag, captured_at, category, game_id)
     );
     CREATE TABLE auditoria_desfases (id INTEGER PRIMARY KEY, body TEXT NOT NULL);
     CREATE TABLE maintenance (start INTEGER NOT NULL, end INTEGER NOT NULL CHECK(end > start),
        PRIMARY KEY(start, end));
     CREATE TABLE legacy_import (singleton INTEGER PRIMARY KEY CHECK(singleton = 1));",
    "CREATE TABLE sync_queue (
        singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
        generation INTEGER NOT NULL, pending INTEGER NOT NULL CHECK(pending IN (0, 1)),
        attempts INTEGER NOT NULL, retry_at INTEGER NOT NULL
     );
     INSERT INTO sync_queue VALUES(1, 0, 0, 0, 0);
     UPDATE sync_queue SET pending = EXISTS(SELECT 1 FROM accounts);",
    "CREATE TABLE alert_history (
        id INTEGER PRIMARY KEY, target TEXT NOT NULL, warning_minutes INTEGER NOT NULL,
        body TEXT NOT NULL, UNIQUE(target, warning_minutes)
     );",
    "ALTER TABLE alert_history ADD COLUMN dismissed INTEGER NOT NULL DEFAULT 0;",
    "CREATE TABLE sync_writer (
        singleton INTEGER PRIMARY KEY CHECK(singleton = 1), writer_id TEXT NOT NULL
     );",
    "CREATE TABLE sync_catalog (
        singleton INTEGER PRIMARY KEY CHECK(singleton = 1), names TEXT NOT NULL
     );
     INSERT INTO sync_catalog VALUES (1, '{}');",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InventoryAdjustment {
    pub tag: Tag,
    pub captured_at: UnixMillis,
    pub row: InventoryRow,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Backup {
    pub format: u32,
    pub accounts: Vec<Account>,
    pub drifts: Vec<Drift>,
    pub maintenance: Vec<Maintenance>,
    pub adjustments: Vec<InventoryAdjustment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingSync {
    pub generation: i64,
    pub attempts: u32,
    pub retry_at: UnixMillis,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct CatalogName {
    revision: UnixMillis,
    name: Option<String>,
}

pub(crate) type SyncCatalog = BTreeMap<GameId, CatalogName>;

pub(crate) fn merge_catalog(target: &mut SyncCatalog, source: &SyncCatalog, rules: &Rules) {
    for (&id, incoming) in source {
        if rules.catalog_item_visible(id)
            && target.get(&id).is_none_or(|current| incoming > current)
        {
            target.insert(id, incoming.clone());
        }
    }
}

pub struct Database {
    conn: Connection,
}

impl Database {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "foreign_keys", true)?;
        let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(Error::Invalid("SQLite WAL unavailable"));
        }
        conn.pragma_update(None, "synchronous", "FULL")?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if !(0..=SCHEMA).contains(&current) {
            return Err(Error::Schema(current));
        }
        for (index, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", index as i64 + 1)?;
        }
        tx.commit()?;
        Ok(Self { conn })
    }

    pub fn alert_history(&self) -> Result<Vec<AlertHistoryEntry>> {
        let mut entries: Vec<AlertHistoryEntry> = query_json(
            &self.conn,
            "SELECT body FROM alert_history WHERE dismissed = 0 ORDER BY id",
            [],
        )?;
        let mut seen = BTreeSet::new();
        for entry in &mut entries {
            normalize_alert(entry)?;
        }
        entries.retain(|entry| seen.insert((entry.target.clone(), entry.warning_minutes)));
        entries.sort_by_key(|entry| entry.at);
        Ok(entries)
    }

    pub fn dismiss_alerts(&mut self, keys: &BTreeSet<AlertHistoryKey>) -> Result<()> {
        if keys.is_empty() {
            return Ok(());
        }
        let tx = self.write()?;
        let mut ids = Vec::new();
        {
            let mut query = tx.prepare("SELECT id, body FROM alert_history WHERE dismissed = 0")?;
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                let body: String = row.get(1)?;
                let mut entry: AlertHistoryEntry = serde_json::from_str(&body)?;
                normalize_alert(&mut entry)?;
                if keys.contains(&entry.key()) {
                    ids.push(row.get::<_, i64>(0)?);
                }
            }
        }
        for id in ids {
            tx.execute("UPDATE alert_history SET dismissed = 1 WHERE id = ?1", [id])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn append_alert_history(
        &mut self,
        entries: Vec<AlertHistoryEntry>,
    ) -> Result<Vec<AlertHistoryEntry>> {
        let tx = self.write()?;
        let mut inserted = Vec::new();
        for mut entry in entries {
            normalize_alert(&mut entry)?;
            let changed = tx.execute(
                "INSERT INTO alert_history (target, warning_minutes, body) VALUES (?1, ?2, ?3)
                 ON CONFLICT(target, warning_minutes) DO NOTHING",
                params![
                    serde_json::to_string(&entry.target)?,
                    entry.warning_minutes.unwrap_or(0),
                    serde_json::to_string(&entry)?
                ],
            )?;
            if changed != 0 {
                inserted.push(entry);
            }
        }
        tx.commit()?;
        Ok(inserted)
    }

    pub fn accounts(&self) -> Result<Vec<Account>> {
        let tx = self.conn.unchecked_transaction()?;
        let accounts = load_accounts(&tx)?;
        tx.commit()?;
        Ok(accounts)
    }

    pub fn import_capture(
        &mut self,
        capture: Capture,
        rules: &Rules,
        catalog: &Catalog,
        now: UnixMillis,
    ) -> Result<Account> {
        let tx = self.write()?;
        let tag = capture.tag().clone();
        let mut state = DomainState::default();
        state.maintenance = load_maintenance(&tx)?;
        state.drifts = load_drifts(&tx)?;
        if let Some(account) = load_account(&tx, tag.as_str())? {
            if account.capture.captured_at() >= capture.captured_at() {
                return Err(Error::Stale);
            }
            let adjustments: Vec<InventoryAdjustment> = query_json(
                &tx,
                "SELECT body FROM inventory_adjustments WHERE tag=?1 AND captured_at=?2",
                params![tag.as_str(), account.capture.captured_at().0],
            )?;
            state.merge_account(account, rules)?;
            state.restore_inventory_adjustments(
                &tag,
                rules,
                adjustments.into_iter().map(|item| item.row),
            )?;
        }
        state.import(capture, rules, catalog, now)?;
        let account = state
            .accounts()
            .get(&tag)
            .ok_or(Error::Invalid("missing imported account"))?
            .clone();
        save_account(&tx, &account, rules)?;
        save_drifts(&tx, &state.drifts)?;
        enqueue(&tx)?;
        tx.commit()?;
        Ok(account)
    }

    pub fn edit(
        &mut self,
        tag: &Tag,
        edit: Edit,
        now: UnixMillis,
        rules: &Rules,
    ) -> Result<Account> {
        let tx = self.write()?;
        let mut account =
            load_account(&tx, tag.as_str())?.ok_or(Error::Invalid("missing account"))?;
        account.metadata.apply(edit, now)?;
        save_account(&tx, &account, rules)?;
        enqueue(&tx)?;
        tx.commit()?;
        Ok(account)
    }

    pub fn set_orders(
        &mut self,
        orders: &[(Tag, u32)],
        now: UnixMillis,
        rules: &Rules,
    ) -> Result<()> {
        let tx = self.write()?;
        for (tag, order) in orders {
            let mut account =
                load_account(&tx, tag.as_str())?.ok_or(Error::Invalid("missing account"))?;
            account.metadata.apply(Edit::Order(*order), now)?;
            save_account(&tx, &account, rules)?;
        }
        if !orders.is_empty() {
            enqueue(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn save_completion_state(&mut self, account: &Account, rules: &Rules) -> Result<()> {
        let tx = self.write()?;
        if Self::update_completion(&tx, account, rules)? {
            enqueue(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn save_completion_batch<'a>(
        &mut self,
        accounts: impl IntoIterator<Item = &'a Account>,
        rules: &Rules,
    ) -> Result<()> {
        let tx = self.write()?;
        let mut changed = false;
        for account in accounts {
            match Self::update_completion(&tx, account, rules) {
                Ok(updated) => changed |= updated,
                Err(Error::Stale) => {}
                Err(error) => return Err(error),
            }
        }
        if changed {
            enqueue(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    fn update_completion(conn: &Connection, account: &Account, rules: &Rules) -> Result<bool> {
        let mut current =
            load_account(conn, account.capture.tag().as_str())?.ok_or(Error::Stale)?;
        if current.capture.captured_at() != account.capture.captured_at() {
            return Err(Error::Stale);
        }
        let field = cokencio_domain::Field::CompletedSlots;
        let incoming = account
            .metadata
            .sync_versions
            .get(&field)
            .copied()
            .unwrap_or_default();
        let saved = current.metadata.merge(&account.metadata)?;
        if saved.completed_slots != current.metadata.completed_slots
            || incoming
                > current
                    .metadata
                    .sync_versions
                    .get(&field)
                    .copied()
                    .unwrap_or_default()
        {
            current.metadata.completed_slots = saved.completed_slots;
            if let Some(version) = saved.sync_versions.get(&field) {
                current.metadata.sync_versions.insert(field, *version);
            }
            save_account(conn, &current, rules)?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn record_maintenance(&mut self, interval: Maintenance) -> Result<()> {
        let interval = Maintenance::new(interval.start, interval.end)?;
        self.conn.execute(
            "INSERT OR IGNORE INTO maintenance VALUES (?1, ?2)",
            params![interval.start.0, interval.end.0],
        )?;
        Ok(())
    }

    pub fn remove_maintenance(&mut self, interval: Maintenance) -> Result<()> {
        self.conn.execute(
            "DELETE FROM maintenance WHERE start=?1 AND end=?2",
            params![interval.start.0, interval.end.0],
        )?;
        Ok(())
    }

    pub fn clear_drifts(&mut self) -> Result<()> {
        self.conn.execute("DELETE FROM auditoria_desfases", [])?;
        Ok(())
    }

    pub fn correct_inventory(
        &mut self,
        tag: &Tag,
        correction: InventoryCorrection,
        rules: &Rules,
    ) -> Result<InventoryRow> {
        if !rules.inventory_item_allowed(&correction.category, correction.id) {
            return Err(Error::Invalid("item outside supported inventory"));
        }
        let tx = self.write()?;
        let account = load_account(&tx, tag.as_str())?.ok_or(Error::Invalid("missing account"))?;
        let at = account.capture.captured_at();
        let saved: Option<String> = tx.query_row(
            "SELECT body FROM inventory_adjustments WHERE tag=?1 AND captured_at=?2 AND category=?3 AND game_id=?4",
            params![tag.as_str(), at.0, correction.category, correction.id.0.to_string()], |row| row.get(0),
        ).optional()?;
        let mut row: InventoryRow = match saved {
            Some(body) => serde_json::from_str::<InventoryAdjustment>(&body)?.row,
            None => cokencio_domain::capture_inventory(&account.capture, rules)?
                .into_iter()
                .find(|row| row.category == correction.category && row.id == correction.id)
                .ok_or(Error::Invalid("unknown inventory entry"))?,
        };
        let reserved = account
            .capture
            .upgrades(rules)?
            .iter()
            .filter(|upgrade| {
                upgrade.id.category == correction.category
                    && upgrade.id.path == [correction.id]
                    && upgrade.id.level == correction.from
            })
            .fold(0u64, |sum, upgrade| sum.saturating_add(upgrade.count));
        row.move_copies(correction.from, correction.to, correction.count, reserved)?;
        save_adjustment(
            &tx,
            &InventoryAdjustment {
                tag: tag.clone(),
                captured_at: at,
                row: row.clone(),
            },
        )?;
        tx.commit()?;
        Ok(row)
    }

    pub fn backup(&self) -> Result<Backup> {
        let tx = self.conn.unchecked_transaction()?;
        let result = Backup {
            format: BACKUP_FORMAT,
            accounts: load_accounts(&tx)?,
            drifts: load_drifts(&tx)?,
            maintenance: load_maintenance(&tx)?,
            adjustments: query_json(&tx, "SELECT body FROM inventory_adjustments ORDER BY tag, captured_at, category, game_id", [])?,
        };
        tx.commit()?;
        Ok(result)
    }

    pub fn export_backup(&self, path: &Path) -> Result<()> {
        files::write_json(path, &self.backup()?)
    }

    pub fn import_backup(&mut self, path: &Path, rules: &Rules) -> Result<()> {
        self.restore(files::read_json(path)?, rules)
    }

    /// Replaces the local database snapshot atomically.
    pub fn restore(&mut self, backup: Backup, rules: &Rules) -> Result<()> {
        let tx = self.write()?;
        restore(&tx, backup, rules)?;
        tx.commit()?;
        Ok(())
    }

    /// Merges a legacy snapshot once, preserving existing accounts and newer captures.
    pub fn migrate_legacy_once(&mut self, path: &Path, rules: &Rules) -> Result<()> {
        let legacy: Value = files::read_json(path)?;
        let backup = legacy_backup(legacy)?;
        let tx = self.write()?;
        let migrated: bool =
            tx.query_row("SELECT EXISTS(SELECT 1 FROM legacy_import)", [], |r| {
                r.get(0)
            })?;
        if migrated {
            return Err(Error::AlreadyMigrated);
        }
        validate_unique(&backup.accounts)?;
        for incoming in backup.accounts {
            validate_account(&incoming, rules)?;
            let merged = match load_account(&tx, incoming.capture.tag().as_str())? {
                Some(current) => current.merge(&incoming)?,
                None => incoming,
            };
            save_account(&tx, &merged, rules)?;
        }
        for interval in backup.maintenance {
            let interval = Maintenance::new(interval.start, interval.end)?;
            tx.execute(
                "INSERT OR IGNORE INTO maintenance VALUES (?1, ?2)",
                params![interval.start.0, interval.end.0],
            )?;
        }
        for adjustment in &backup.adjustments {
            if adjustment.captured_at.0 <= 0 {
                return Err(Error::Invalid("invalid adjustment timestamp"));
            }
            if !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM inventory_adjustments WHERE tag=?1 AND captured_at=?2 AND category=?3 AND game_id=?4)",
                params![adjustment.tag.as_str(), adjustment.captured_at.0, adjustment.row.category, adjustment.row.id.0.to_string()],
                |row| row.get::<_, bool>(0),
            )? {
                save_adjustment(&tx, adjustment)?;
            }
        }
        let mut drifts = load_drifts(&tx)?;
        for drift in backup.drifts {
            if !drifts.contains(&drift) {
                drifts.push(drift);
            }
        }
        drifts.sort_by_key(|entry| entry.observed_at);
        save_drifts(&tx, &drifts)?;
        enqueue(&tx)?;
        tx.execute("INSERT INTO legacy_import VALUES(1)", [])?;
        tx.commit()?;
        Ok(())
    }

    pub fn pending_sync(&self) -> Result<Option<PendingSync>> {
        Ok(self
            .conn
            .query_row(
                "SELECT generation, attempts, retry_at FROM sync_queue WHERE pending=1",
                [],
                |row| {
                    Ok(PendingSync {
                        generation: row.get(0)?,
                        attempts: row.get(1)?,
                        retry_at: UnixMillis(row.get(2)?),
                    })
                },
            )
            .optional()?)
    }

    pub fn remember_catalog(
        &mut self,
        local: &Catalog,
        bundled: &Catalog,
        rules: &Rules,
    ) -> Result<()> {
        let tx = self.write()?;
        let mut names = read_sync_catalog(&tx)?;
        let previous_size = names.len();
        for (&id, name) in local {
            if rules.catalog_item_visible(id) && bundled.get(&id) != Some(name) {
                names.entry(id).or_insert_with(|| CatalogName {
                    revision: UnixMillis(0),
                    name: Some(name.clone()),
                });
            }
        }
        if names.len() != previous_size {
            save_sync_catalog(&tx, &names)?;
            enqueue(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn edit_catalog(
        &mut self,
        before: &Catalog,
        after: &Catalog,
        now: UnixMillis,
        rules: &Rules,
    ) -> Result<()> {
        let tx = self.write()?;
        let mut names = read_sync_catalog(&tx)?;
        let ids: BTreeSet<_> = before.keys().chain(after.keys()).copied().collect();
        let mut edited = false;
        for id in ids {
            if rules.catalog_item_visible(id) && before.get(&id) != after.get(&id) {
                let revision = names.get(&id).map_or(now, |old| {
                    UnixMillis(now.0.max(old.revision.0.saturating_add(1)))
                });
                names.insert(
                    id,
                    CatalogName {
                        revision,
                        name: after.get(&id).cloned(),
                    },
                );
                edited = true;
            }
        }
        if edited {
            save_sync_catalog(&tx, &names)?;
            enqueue(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn apply_synced_catalog(&self, names: &mut Catalog, rules: &Rules) -> Result<()> {
        for (id, entry) in read_sync_catalog(&self.conn)? {
            if rules.catalog_item_visible(id) {
                if let Some(name) = entry.name {
                    names.insert(id, name);
                } else {
                    names.remove(&id);
                }
            }
        }
        Ok(())
    }

    pub fn defer_sync(&mut self, generation: i64, now: UnixMillis) -> Result<()> {
        let tx = self.write()?;
        tx.execute(
            "UPDATE sync_queue SET retry_at=?2 + (1000 << MIN(attempts, 8)), attempts=MIN(attempts+1, 9)
             WHERE generation=?1 AND pending=1", params![generation, now.0.min(i64::MAX - 256_000)],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn request_sync(&mut self) -> Result<()> {
        let tx = self.write()?;
        enqueue(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn sync_writer(&mut self, candidate: &str) -> Result<String> {
        let tx = self.write()?;
        tx.execute(
            "INSERT INTO sync_writer VALUES(1, ?1) ON CONFLICT(singleton) DO NOTHING",
            [candidate],
        )?;
        let writer = tx.query_row("SELECT writer_id FROM sync_writer", [], |row| row.get(0))?;
        tx.commit()?;
        Ok(writer)
    }

    /// Merges remote reads and snapshots the exact generation to upload in one transaction.
    pub fn merge_for_sync(
        &mut self,
        remote: &[Account],
        rules: &Rules,
    ) -> Result<(i64, Vec<Account>)> {
        let (generation, accounts, _) =
            self.merge_drive_data(remote, &SyncCatalog::new(), rules)?;
        Ok((generation, accounts))
    }

    pub(crate) fn merge_drive_data(
        &mut self,
        remote: &[Account],
        catalog: &SyncCatalog,
        rules: &Rules,
    ) -> Result<(i64, Vec<Account>, SyncCatalog)> {
        let tx = self.write()?;
        validate_unique(remote)?;
        for incoming in remote {
            validate_account(incoming, rules)?;
            let current = load_account(&tx, incoming.capture.tag().as_str())?;
            if let Some(current) = current {
                let merged = current.merge(incoming)?;
                if current != merged {
                    save_account(&tx, &merged, rules)?;
                }
            } else {
                save_account(&tx, incoming, rules)?;
            }
        }
        let generation = tx.query_row("SELECT generation FROM sync_queue", [], |row| row.get(0))?;
        let accounts = load_accounts(&tx)?;
        let mut names = read_sync_catalog(&tx)?;
        if !catalog.is_empty() {
            merge_catalog(&mut names, catalog, rules);
            save_sync_catalog(&tx, &names)?;
        }
        tx.commit()?;
        Ok((generation, accounts, names))
    }

    pub(crate) fn ensure_sync_pending(&mut self, generation: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE sync_queue SET pending=1 WHERE generation=?1",
            [generation],
        )?;
        Ok(())
    }

    pub fn acknowledge_sync(&mut self, generation: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE sync_queue SET pending=0, attempts=0, retry_at=0 WHERE generation=?1",
            [generation],
        )?;
        Ok(())
    }

    fn write(&mut self) -> Result<Transaction<'_>> {
        Ok(self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?)
    }
}

fn read_sync_catalog(conn: &Connection) -> Result<SyncCatalog> {
    let names: String = conn.query_row(
        "SELECT names FROM sync_catalog WHERE singleton=1",
        [],
        |row| row.get(0),
    )?;
    Ok(serde_json::from_str(&names)?)
}

fn save_sync_catalog(conn: &Connection, names: &SyncCatalog) -> Result<()> {
    conn.execute(
        "UPDATE sync_catalog SET names=?1 WHERE singleton=1",
        [serde_json::to_string(names)?],
    )?;
    Ok(())
}

fn enqueue(conn: &Connection) -> Result<()> {
    conn.execute(
        "UPDATE sync_queue SET generation=generation+1, pending=1, attempts=0, retry_at=0 WHERE generation<9223372036854775807",
        [],
    ).and_then(|rows| if rows == 1 { Ok(()) } else { Err(rusqlite::Error::InvalidQuery) })?;
    Ok(())
}

fn normalize_alert(entry: &mut AlertHistoryEntry) -> Result<()> {
    if let Ok(identity) = serde_json::from_str::<cokencio_domain::Identity>(&entry.target.element) {
        entry.target.element = serde_json::to_value(identity)?.to_string();
    }
    Ok(())
}

fn query_json<T: DeserializeOwned, P: rusqlite::Params>(
    conn: &Connection,
    sql: &str,
    params: P,
) -> Result<Vec<T>> {
    let mut statement = conn.prepare(sql)?;
    let mut rows = statement.query(params)?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        let text: String = row.get(0)?;
        result.push(serde_json::from_str(&text)?);
    }
    Ok(result)
}

fn load_account(conn: &Connection, tag: &str) -> Result<Option<Account>> {
    let saved: Option<(String, String)> = conn
        .query_row(
            "SELECT capture, metadata FROM accounts WHERE tag=?1",
            [tag],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((capture, metadata)) = saved else {
        return Ok(None);
    };
    let mut metadata: Metadata = serde_json::from_str(&metadata)?;
    metadata.upgrade_history = query_json(
        conn,
        "SELECT body FROM upgrade_history WHERE tag=?1 ORDER BY ordinal",
        [tag],
    )?;
    metadata.building_inventory = query_json(
        conn,
        "SELECT body FROM building_inventory WHERE tag=?1 ORDER BY ordinal",
        [tag],
    )?;
    let mut statement =
        conn.prepare("SELECT group_id, body FROM completed_slots WHERE tag=?1 ORDER BY group_id")?;
    let mut rows = statement.query([tag])?;
    while let Some(row) = rows.next()? {
        let body: String = row.get(1)?;
        metadata
            .completed_slots
            .insert(row.get(0)?, serde_json::from_str(&body)?);
    }
    Ok(Some(Account {
        capture: serde_json::from_str(&capture)?,
        metadata,
    }))
}

fn load_accounts(conn: &Connection) -> Result<Vec<Account>> {
    let mut query = conn.prepare("SELECT tag FROM accounts ORDER BY tag")?;
    let tags = query.query_map([], |row| row.get::<_, String>(0))?;
    tags.map(|tag| load_account(conn, &tag?)?.ok_or(Error::Invalid("missing account row")))
        .collect()
}

fn save_account(conn: &Connection, account: &Account, rules: &Rules) -> Result<()> {
    let tag = account.capture.tag().as_str();
    let mut metadata = account.metadata.clone();
    let history = std::mem::take(&mut metadata.upgrade_history);
    let slots = std::mem::take(&mut metadata.completed_slots);
    let inventory = std::mem::take(&mut metadata.building_inventory);
    validate_inventory(&inventory)?;
    conn.execute(
        "INSERT INTO accounts VALUES (?1, ?2, ?3, ?4) ON CONFLICT(tag) DO UPDATE SET
         captured_at=excluded.captured_at, capture=excluded.capture, metadata=excluded.metadata",
        params![
            tag,
            account.capture.captured_at().0,
            serde_json::to_string(&account.capture)?,
            serde_json::to_string(&metadata)?
        ],
    )?;
    conn.execute("DELETE FROM upgrade_history WHERE tag=?1", [tag])?;
    for (index, entry) in history
        .iter()
        .skip(history.len().saturating_sub(200))
        .enumerate()
    {
        conn.execute(
            "INSERT INTO upgrade_history VALUES (?1, ?2, ?3)",
            params![tag, index as i64, serde_json::to_string(entry)?],
        )?;
    }
    conn.execute("DELETE FROM completed_slots WHERE tag=?1", [tag])?;
    for (group, mut entries) in slots {
        if let Some(rule) = rules.groups.get(&group) {
            limit_slots(&mut entries, rule.capacity);
        }
        if !entries.is_empty() {
            conn.execute(
                "INSERT INTO completed_slots VALUES (?1, ?2, ?3)",
                params![tag, group, serde_json::to_string(&entries)?],
            )?;
        }
    }
    conn.execute("DELETE FROM building_inventory WHERE tag=?1", [tag])?;
    for (index, row) in inventory.iter().enumerate() {
        conn.execute(
            "INSERT INTO building_inventory VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                tag,
                row.category,
                row.id.0.to_string(),
                i64::try_from(index).map_err(|_| cokencio_domain::DomainError::Overflow)?,
                serde_json::to_string(row)?
            ],
        )?;
    }
    Ok(())
}

fn limit_slots(entries: &mut Vec<Completion>, mut remaining: u64) {
    entries.sort_by_key(|entry| entry.estimated_at);
    for entry in entries.iter_mut().rev() {
        entry.count = entry.count.min(remaining);
        remaining -= entry.count;
    }
    entries.retain(|entry| entry.count != 0);
}

fn validate_inventory(rows: &[InventoryRow]) -> Result<()> {
    let mut ids = BTreeSet::new();
    for row in rows {
        row.total()?;
        let mut levels = BTreeSet::new();
        if !ids.insert((&row.category, row.id))
            || row
                .levels
                .iter()
                .any(|level| level.count == 0 || !levels.insert(level.level))
        {
            return Err(Error::Invalid("duplicate inventory entry or zero quantity"));
        }
    }
    Ok(())
}

fn validate_account(account: &Account, rules: &Rules) -> Result<()> {
    account.capture.upgrades(rules)?;
    account.capture.clock_cooldown(rules)?;
    cokencio_domain::capture_inventory(&account.capture, rules)?;
    validate_inventory(&account.metadata.building_inventory)
}

fn validate_unique(accounts: &[Account]) -> Result<()> {
    let mut tags = BTreeSet::new();
    if accounts
        .iter()
        .any(|account| !tags.insert(account.capture.tag()))
    {
        return Err(Error::Invalid("duplicate account in snapshot"));
    }
    Ok(())
}

fn save_adjustment(conn: &Connection, adjustment: &InventoryAdjustment) -> Result<()> {
    validate_inventory(std::slice::from_ref(&adjustment.row))?;
    conn.execute(
        "INSERT INTO inventory_adjustments VALUES (?1, ?2, ?3, ?4, ?5)
        ON CONFLICT(tag, captured_at, category, game_id) DO UPDATE SET body=excluded.body",
        params![
            adjustment.tag.as_str(),
            adjustment.captured_at.0,
            adjustment.row.category,
            adjustment.row.id.0.to_string(),
            serde_json::to_string(adjustment)?
        ],
    )?;
    Ok(())
}

fn load_drifts(conn: &Connection) -> Result<Vec<Drift>> {
    query_json(conn, "SELECT body FROM auditoria_desfases ORDER BY id", [])
}

fn save_drifts(conn: &Connection, drifts: &[Drift]) -> Result<()> {
    conn.execute("DELETE FROM auditoria_desfases", [])?;
    for drift in drifts.iter().skip(drifts.len().saturating_sub(50)) {
        conn.execute(
            "INSERT INTO auditoria_desfases(body) VALUES (?1)",
            [serde_json::to_string(drift)?],
        )?;
    }
    Ok(())
}

fn load_maintenance(conn: &Connection) -> Result<Vec<Maintenance>> {
    let mut statement = conn.prepare("SELECT start, end FROM maintenance ORDER BY start, end")?;
    let rows = statement.query_map([], |row| {
        Ok(Maintenance {
            start: UnixMillis(row.get(0)?),
            end: UnixMillis(row.get(1)?),
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn restore(conn: &Connection, backup: Backup, rules: &Rules) -> Result<()> {
    if backup.format != BACKUP_FORMAT {
        return Err(Error::Schema(i64::from(backup.format)));
    }
    validate_unique(&backup.accounts)?;
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM accounts", [], |row| row.get(0))?;
    if backup.accounts.is_empty() && count > 0 {
        return Err(Error::Invalid("empty backup would erase saved accounts"));
    }
    conn.execute("DELETE FROM accounts", [])?;
    conn.execute("DELETE FROM maintenance", [])?;
    for account in &backup.accounts {
        validate_account(account, rules)?;
        save_account(conn, account, rules)?;
    }
    for interval in backup.maintenance {
        let interval = Maintenance::new(interval.start, interval.end)?;
        conn.execute(
            "INSERT OR IGNORE INTO maintenance VALUES (?1, ?2)",
            params![interval.start.0, interval.end.0],
        )?;
    }
    for adjustment in &backup.adjustments {
        if adjustment.captured_at.0 <= 0 {
            return Err(Error::Invalid("invalid adjustment timestamp"));
        }
        save_adjustment(conn, adjustment)?;
    }
    save_drifts(conn, &backup.drifts)?;
    enqueue(conn)
}

fn legacy_backup(raw: Value) -> Result<Backup> {
    let mut drifts = Vec::new();
    let mut maintenance = Vec::new();
    let mut adjustments = Vec::new();
    let accounts = match raw {
        Value::Object(mut envelope)
            if envelope.contains_key("accounts") || envelope.contains_key("cuentas") =>
        {
            drifts = legacy_section(&mut envelope, "auditoria_desfases")?;
            maintenance = legacy_section(&mut envelope, "maintenance")?;
            adjustments = legacy_section(&mut envelope, "adjustments")?;
            envelope
                .remove("accounts")
                .or_else(|| envelope.remove("cuentas"))
                .ok_or(Error::Invalid("missing legacy accounts"))?
        }
        Value::Object(ref entry) if entry.contains_key("tag") || entry.contains_key("capture") => {
            Value::Array(vec![raw])
        }
        _ => raw,
    };
    let accounts = match accounts {
        Value::Object(entries) => entries
            .into_iter()
            .map(|(tag, account)| legacy_account(Some(tag), account))
            .collect::<Result<Vec<_>>>()?,
        Value::Array(entries) => entries
            .into_iter()
            .map(|account| legacy_account(None, account))
            .collect::<Result<Vec<_>>>()?,
        _ => return Err(Error::Invalid("invalid legacy accounts")),
    };
    if accounts.is_empty() {
        return Err(Error::Invalid("empty legacy snapshot"));
    }
    Ok(Backup {
        format: BACKUP_FORMAT,
        accounts,
        drifts,
        maintenance,
        adjustments,
    })
}

fn legacy_section<T: DeserializeOwned>(
    envelope: &mut Map<String, Value>,
    key: &str,
) -> Result<Vec<T>> {
    envelope.remove(key).map_or_else(
        || Ok(Vec::new()),
        |value| Ok(serde_json::from_value(value)?),
    )
}

fn legacy_account(tag: Option<String>, raw: Value) -> Result<Account> {
    let Value::Object(mut fields) = raw else {
        return Err(Error::Invalid("invalid legacy account"));
    };
    let mut metadata = match fields.remove("metadata") {
        Some(Value::Object(metadata)) => metadata,
        Some(_) => return Err(Error::Invalid("invalid legacy metadata")),
        None => Map::new(),
    };
    for key in [
        "customName",
        "order",
        "hideBB",
        "hidePets",
        "muteAlerts",
        "tasks",
        "events",
        "trackers",
        "buildingInventory",
        "upgradeHistory",
        "completedSlots",
    ] {
        if let Some(value) = fields.remove(key) {
            metadata.insert(key.to_owned(), value);
        }
    }
    if let Some(mut versions) = fields
        .remove("syncVersions")
        .or_else(|| metadata.remove("syncVersions"))
    {
        if let Some(versions) = versions.as_object_mut() {
            for value in versions.values_mut() {
                if let Some(version) = value.as_u64() {
                    *value = serde_json::json!({"editedAtMs": 0, "version": version});
                }
            }
        }
        metadata.insert("syncVersions".into(), versions);
    }
    let mut capture = fields.remove("capture").unwrap_or(Value::Object(fields));
    if let (Some(tag), Some(capture)) = (tag, capture.as_object_mut()) {
        if let Some(existing) = capture.get("tag") {
            let existing = existing
                .as_str()
                .ok_or(Error::Invalid("invalid legacy account tag"))?;
            if Tag::new(existing)? != Tag::new(&tag)? {
                return Err(Error::Invalid("legacy key differs from capture tag"));
            }
        } else {
            capture.insert("tag".into(), Value::String(tag));
        }
    }
    Ok(Account {
        capture: serde_json::from_value(capture)?,
        metadata: serde_json::from_value(Value::Object(metadata))?,
    })
}
