use cokencio_domain::{
    Capture, Catalog, Edit, GameId, InventoryCorrection, Level, Maintenance, Tag, UnixMillis,
};
use cokencio_storage::{
    ingest::{self, Event, Source},
    Database, Error, ExternalFiles,
};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tempfile::tempdir;

fn defaults() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../defaults")
}

fn sample(tag: &str, timestamp: i64, timer: i64) -> Capture {
    serde_json::from_value(json!({
        "tag": tag, "timestamp": timestamp,
        "buildings": [{"data": 1, "lvl": 2, "cnt": 2}, {"data": 1, "lvl": 2, "timer": timer}]
    }))
    .unwrap()
}

#[test]
fn installs_valid_templates_and_preserves_local_edits() {
    let dir = tempdir().unwrap();
    let files = ExternalFiles::initialize(dir.path(), &defaults()).unwrap();
    let mut config = files.load_config().unwrap();
    config.volume_percent = 65;
    files.save_config(&config).unwrap();
    config.volume_percent = 0;
    assert!(files.save_config(&config).is_err());
    let files = ExternalFiles::initialize(dir.path(), &defaults()).unwrap();
    assert_eq!(files.load_config().unwrap().volume_percent, 65);
    assert_eq!(files.load_rules().unwrap().groups.len(), 5);
    let catalog = Catalog::from([(GameId(99999), "Ejemplo".to_owned())]);
    files.save_catalog(&catalog).unwrap();
    assert_eq!(files.load_catalog().unwrap(), catalog);
    assert!(files.save_rules(&json!({})).is_err());
    assert_eq!(files.load_rules().unwrap().groups.len(), 5);
}

#[cfg(unix)]
#[test]
fn new_profile_directory_is_private() {
    use std::os::unix::fs::PermissionsExt;

    let parent = tempdir().unwrap();
    let profile = parent.path().join("perfil");
    ExternalFiles::initialize(&profile, &defaults()).unwrap();
    let permissions = fs::metadata(&profile).unwrap().permissions();
    assert_eq!(permissions.mode() & 0o077, 0);
}

#[test]
fn sqlite_round_trip_and_atomic_restore() {
    let dir = tempdir().unwrap();
    let files = ExternalFiles::initialize(dir.path(), &defaults()).unwrap();
    let rules = files.load_rules().unwrap();
    let path = dir.path().join("state.sqlite");
    let mut db = Database::open(&path).unwrap();
    let catalog = Catalog::new();
    let tag = Tag::new("A").unwrap();
    let now = UnixMillis(100_000);
    db.import_capture(sample("A", 100, 500), &rules, &catalog, now)
        .unwrap();
    db.edit(&tag, Edit::Name("Local".into()), now, &rules)
        .unwrap();
    let correction = || InventoryCorrection {
        category: "buildings".into(),
        id: GameId(1),
        from: Some(Level(2)),
        to: Some(Level(3)),
        count: 1,
    };
    for _ in 0..2 {
        db.correct_inventory(&tag, correction(), &rules).unwrap();
    }
    assert!(db.correct_inventory(&tag, correction(), &rules).is_err());
    let interval = Maintenance::new(UnixMillis(1), UnixMillis(2)).unwrap();
    db.record_maintenance(interval).unwrap();
    assert!(matches!(
        db.import_capture(sample("A", 100, 3), &rules, &catalog, now),
        Err(Error::Stale)
    ));
    db.import_capture(sample("A", 101, 510), &rules, &catalog, now)
        .unwrap();
    let json = dir.path().join("backup.json");
    db.export_backup(&json).unwrap();
    drop(db);
    let mut restored = Database::open(dir.path().join("restored.sqlite")).unwrap();
    restored.import_backup(&json, &rules).unwrap();
    let state = restored.backup().unwrap();
    assert_eq!(state.accounts[0].display_name(), "Local");
    assert_eq!(state.accounts[0].capture.captured_at(), UnixMillis(101_000));
    assert_eq!(state.maintenance, [interval]);
    assert_eq!(state.adjustments[0].row.quantity(Some(Level(3))), 2);
    let mut broken = state;
    broken.adjustments[0].tag = Tag::new("B").unwrap();
    assert!(restored.restore(broken, &rules).is_err());
    assert_eq!(restored.accounts().unwrap()[0].display_name(), "Local");
    let direct = rusqlite::Connection::open(path).unwrap();
    let mode: String = direct
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
}

#[test]
fn audit_uses_the_previous_capture_inventory_adjustment() {
    let dir = tempdir().unwrap();
    let rules = ExternalFiles::initialize(dir.path(), &defaults())
        .unwrap()
        .load_rules()
        .unwrap();
    let mut db = Database::open(dir.path().join("audit.sqlite")).unwrap();
    for tag in ["CORREGIDA", "ORIGINAL"] {
        let before: Capture = serde_json::from_value(json!({
            "tag": tag, "timestamp": 100,
            "buildings": [{"data": 1, "lvl": 2, "timer": 500}, {"data": 1, "lvl": 1}]
        }))
        .unwrap();
        db.import_capture(before, &rules, &Catalog::new(), UnixMillis(100_000))
            .unwrap();
    }
    db.correct_inventory(
        &Tag::new("CORREGIDA").unwrap(),
        InventoryCorrection {
            category: "buildings".into(),
            id: GameId(1),
            from: Some(Level(1)),
            to: Some(Level(2)),
            count: 1,
        },
        &rules,
    )
    .unwrap();
    for tag in ["CORREGIDA", "ORIGINAL"] {
        let after: Capture = serde_json::from_value(json!({
            "tag": tag, "timestamp": 131,
            "buildings": [{"data": 1, "lvl": 2, "timer": 349}, {"data": 1, "lvl": 1}]
        }))
        .unwrap();
        db.import_capture(after, &rules, &Catalog::new(), UnixMillis(131_000))
            .unwrap();
    }
    let drifts = db.backup().unwrap().drifts;
    assert_eq!(drifts.len(), 1);
    assert_eq!(drifts[0].account.as_str(), "#ORIGINAL");
}

#[test]
fn legacy_migration_is_once_only_and_keeps_unknown_capture_fields() {
    let dir = tempdir().unwrap();
    let rules = ExternalFiles::initialize(dir.path(), &defaults())
        .unwrap()
        .load_rules()
        .unwrap();
    let legacy = dir.path().join("legacy.json");
    fs::write(&legacy, br#"{"accounts":{"ABC":{"timestamp":"100","customName":"Casa","syncVersions":{"customName":7},"future":[42]}}}"#).unwrap();
    let path = dir.path().join("state.sqlite");
    let mut db = Database::open(&path).unwrap();
    db.migrate_legacy_once(&legacy, &rules).unwrap();
    let accounts = db.accounts().unwrap();
    assert_eq!(accounts[0].display_name(), "Casa");
    assert_eq!(accounts[0].capture.raw_fields()["future"], json!([42]));
    drop(db);
    assert!(matches!(
        Database::open(path)
            .unwrap()
            .migrate_legacy_once(&legacy, &rules),
        Err(Error::AlreadyMigrated)
    ));
}

#[test]
fn remote_merge_and_persisted_retry_do_not_acknowledge_new_edit() {
    let dir = tempdir().unwrap();
    let rules = ExternalFiles::initialize(dir.path(), &defaults())
        .unwrap()
        .load_rules()
        .unwrap();
    let path = dir.path().join("state.sqlite");
    let tag = Tag::new("A").unwrap();
    let now = UnixMillis(100_000);
    let mut db = Database::open(&path).unwrap();
    let mut remote = db
        .import_capture(sample("A", 100, 10), &rules, &Catalog::new(), now)
        .unwrap();
    remote.metadata.apply(Edit::MuteAlerts(true), now).unwrap();
    db.edit(&tag, Edit::Name("Local".to_owned()), now, &rules)
        .unwrap();
    let (revision, accounts) = db.merge_for_sync(&[remote], &rules).unwrap();
    assert_eq!(accounts[0].display_name(), "Local");
    assert!(accounts[0].metadata.mute_alerts);
    db.edit(&tag, Edit::AddTask("Tarea".to_owned()), now, &rules)
        .unwrap();
    db.acknowledge_sync(revision).unwrap();
    let newer = db.pending_sync().unwrap().unwrap();
    assert!(newer.generation > revision);
    db.defer_sync(newer.generation, now).unwrap();
    drop(db);
    let mut reopened = Database::open(path).unwrap();
    let pending = reopened.pending_sync().unwrap().unwrap();
    assert_eq!(pending.attempts, 1);
    assert_eq!(pending.retry_at, UnixMillis(now.0 + 1_000));
    reopened.acknowledge_sync(pending.generation).unwrap();
    assert!(reopened.pending_sync().unwrap().is_none());
}

#[tokio::test]
async fn scan_and_ingest_in_chronological_order() {
    let temp = tempdir().unwrap();
    let files = ExternalFiles::initialize(temp.path().join("defaults"), &defaults()).unwrap();
    let folder = temp.path().join("watch");
    fs::create_dir_all(folder.join("nested")).unwrap();
    for (name, capture) in [
        ("a.json", sample("A", 250, 200)),
        ("z.json", sample("A", 100, 500)),
        ("b.json", sample("B", 120, 100)),
        ("nested/ignored.json", sample("C", 150, 200)),
    ] {
        fs::write(folder.join(name), serde_json::to_vec(&capture).unwrap()).unwrap();
    }
    fs::write(folder.join("invalid.json"), br#"{"tag":"A""#).unwrap();
    let scan = ingest::scan_folder(&folder).await.unwrap();
    assert_eq!(scan.rejected.len(), 1);
    let path = temp.path().join("state.sqlite");
    let (shutdown, stop) = tokio::sync::watch::channel(false);
    let (event_sender, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (queue, worker) = ingest::start(
        path.clone(),
        Arc::new(files.load_rules().unwrap()),
        Arc::new(Catalog::new()),
        stop,
        event_sender,
    );
    for (file, capture) in scan.captures {
        queue.submit(capture, Source::File(file)).await.unwrap();
    }
    let times = tokio::time::timeout(Duration::from_secs(5), async {
        let mut times = Vec::new();
        while times.len() < 3 {
            match events.recv().await.unwrap() {
                Event::Imported { captured_at, .. } => times.push(captured_at.0),
                Event::Rejected { error, .. } => panic!("{error}"),
                _ => {}
            }
        }
        times
    })
    .await
    .unwrap();
    assert_eq!(times, [100_000, 120_000, 250_000]);
    shutdown.send(true).unwrap();
    worker.await.unwrap();
    assert_eq!(Database::open(path).unwrap().accounts().unwrap().len(), 2);
}

#[test]
fn saves_bounded_histories_and_limits_completed_slot_counts() {
    use cokencio_domain::{
        Completion, DomainState, Drift, Field, Transition, TransitionKind, Version,
    };
    let dir = tempdir().unwrap();
    let rules = ExternalFiles::initialize(dir.path(), &defaults())
        .unwrap()
        .load_rules()
        .unwrap();
    let mut db = Database::open(dir.path().join("state.sqlite")).unwrap();
    let capture = sample("A", 100, 500);
    let tag = capture.tag().clone();
    db.import_capture(
        capture.clone(),
        &rules,
        &Catalog::new(),
        UnixMillis(100_000),
    )
    .unwrap();
    let id = capture.upgrades(&rules).unwrap()[0].id.clone();
    let mut backup = db.backup().unwrap();
    let metadata = &mut backup.accounts[0].metadata;
    metadata.upgrade_history = (1..=205)
        .map(|second| Transition {
            kind: TransitionKind::Started,
            id: id.clone(),
            observed_at: UnixMillis(second),
            count: 1,
            unmatched_previous: 0,
            new_candidates: 1,
            manually_confirmed: 0,
        })
        .collect();
    metadata.completed_slots.insert(
        id.group.clone(),
        vec![Completion {
            id: id.clone(),
            observed_at: UnixMillis(10),
            estimated_at: UnixMillis(9),
            count: 10,
        }],
    );
    backup.drifts = (1..=55)
        .map(|second| Drift {
            account: tag.clone(),
            account_name: "A".to_owned(),
            upgrade_name: "1".to_owned(),
            id: id.clone(),
            previous: UnixMillis(1),
            observed_at: UnixMillis(second + 1),
            expected_ms: 120_002,
            observed_ms: 2,
            difference_ms: 120_000,
        })
        .collect();
    db.restore(backup, &rules).unwrap();
    let restored = db.backup().unwrap();
    assert_eq!(restored.drifts.len(), 50);
    assert_eq!(restored.drifts[0].observed_at, UnixMillis(7));
    let saved = &restored.accounts[0].metadata;
    assert_eq!(saved.upgrade_history.len(), 200);
    assert_eq!(saved.upgrade_history[0].observed_at, UnixMillis(6));
    assert_eq!(
        saved.completed_slots[&id.group][0].count,
        rules.groups[&id.group].capacity
    );

    let mut state = DomainState::default();
    state
        .merge_account(restored.accounts[0].clone(), &rules)
        .unwrap();
    state.tick(UnixMillis(600_000), &rules).unwrap();
    let mut completed = state.accounts()[&tag].clone();
    completed.metadata.sync_versions.insert(
        Field::CompletedSlots,
        Version {
            edited_at_ms: 600_000,
            version: 2,
        },
    );
    db.save_completion_state(&completed, &rules).unwrap();
    assert_eq!(
        db.accounts().unwrap()[0].metadata.completed_slots,
        completed.metadata.completed_slots
    );
}

#[test]
fn full_backup_transfers_rules_catalogue_and_opt_in_preferences() {
    let root = tempdir().unwrap();
    let files = ExternalFiles::initialize(root.path().join("source"), &defaults()).unwrap();
    let rules = files.load_rules().unwrap();
    let mut config = files.load_config().unwrap();
    config.volume_percent = 45;
    config.sync.enabled = true;
    files.save_config(&config).unwrap();
    let catalog = Catalog::from([(GameId(1), "Edificio".to_owned())]);
    files.save_catalog(&catalog).unwrap();
    let mut source = Database::open(root.path().join("source.sqlite")).unwrap();
    source
        .import_capture(sample("A", 100, 500), &rules, &catalog, UnixMillis(100_000))
        .unwrap();
    let path = root.path().join("full.json");
    files.export_full_backup(&source, &path).unwrap();

    let files = ExternalFiles::initialize(root.path().join("destination"), &defaults()).unwrap();
    let mut target = Database::open(root.path().join("destination.sqlite")).unwrap();
    files.import_full_backup(&mut target, &path, true).unwrap();
    assert_eq!(target.accounts().unwrap(), source.accounts().unwrap());
    assert_eq!(files.load_catalog().unwrap(), catalog);
    let restored = files.load_config().unwrap();
    assert_eq!(restored.volume_percent, 45);
    assert!(!restored.sync.enabled);
}

#[tokio::test]
async fn unlinked_drive_preserves_pending_local_work_without_network() {
    use cokencio_storage::drive::{DriveSync, OAuthClient, Status, TokenVault};
    use zeroize::Zeroizing;

    struct EmptyVault;

    impl TokenVault for EmptyVault {
        fn load(&self) -> cokencio_storage::Result<Option<Zeroizing<String>>> {
            Ok(None)
        }
        fn save(&self, _: &str) -> cokencio_storage::Result<()> {
            panic!("unexpected token write")
        }
        fn delete(&self) -> cokencio_storage::Result<()> {
            Ok(())
        }
    }

    let root = tempdir().unwrap();
    let rules = Arc::new(
        ExternalFiles::initialize(root.path(), &defaults())
            .unwrap()
            .load_rules()
            .unwrap(),
    );
    let path = root.path().join("state.sqlite");
    let mut db = Database::open(&path).unwrap();
    db.request_sync().unwrap();
    let pending = db.pending_sync().unwrap();
    let oauth = OAuthClient::new("fixture".to_owned(), None, Arc::new(EmptyVault)).unwrap();
    let drive = DriveSync::new(path, rules, Arc::new(oauth)).unwrap();
    let status = drive.status();
    assert!(!drive.sync_once().await.unwrap());
    assert_eq!(*status.borrow(), Status::Offline);
    assert!(!status.has_changed().unwrap());
    assert_eq!(db.pending_sync().unwrap(), pending);
}

#[test]
fn reordering_is_atomic_when_a_tag_is_missing() {
    let dir = tempdir().unwrap();
    let rules = ExternalFiles::initialize(dir.path(), &defaults())
        .unwrap()
        .load_rules()
        .unwrap();
    let mut db = Database::open(dir.path().join("state.sqlite")).unwrap();
    let at = UnixMillis(110_000);
    let account = db
        .import_capture(sample("A", 100, 100), &rules, &Catalog::new(), at)
        .unwrap();
    let tag = account.capture.tag().clone();
    let absent = Tag::new("B").unwrap();
    assert!(db
        .set_orders(&[(tag.clone(), 0), (absent, 1)], at, &rules)
        .is_err());
    assert_eq!(
        db.accounts().unwrap()[0].metadata.order,
        account.metadata.order
    );
    db.set_orders(&[(tag, 3)], at, &rules).unwrap();
    assert_eq!(db.accounts().unwrap()[0].metadata.order, 3);
}

#[tokio::test]
async fn automatic_clipboard_reports_parse_and_read_failures_and_commits_once() {
    use cokencio_storage::ingest::{Clipboard, WatchSettings};
    use std::{io, sync::Mutex};
    use tokio::sync::{mpsc, watch};

    struct ReadClipboard(Mutex<Result<String, &'static str>>);
    impl Clipboard for ReadClipboard {
        fn text(&self) -> io::Result<Option<String>> {
            self.0
                .lock()
                .unwrap()
                .clone()
                .map(Some)
                .map_err(io::Error::other)
        }
    }
    async fn next(events: &mut mpsc::UnboundedReceiver<Event>) -> Event {
        tokio::time::timeout(Duration::from_secs(4), events.recv())
            .await
            .unwrap()
            .unwrap()
    }

    let temp = tempdir().unwrap();
    let path = temp.path().join("storage.sqlite");
    let rules = ExternalFiles::initialize(temp.path(), &defaults())
        .unwrap()
        .load_rules()
        .unwrap();
    let (stop, stop_rx) = watch::channel(false);
    let (sender, mut events) = mpsc::unbounded_channel();
    let (queue, worker) = ingest::start(
        path.clone(),
        Arc::new(rules),
        Arc::new(Catalog::new()),
        stop_rx.clone(),
        sender,
    );
    let (_settings, settings) = watch::channel(WatchSettings {
        enabled: true,
        sync_folder: None,
    });
    let clipboard = Arc::new(ReadClipboard(Mutex::new(Err(
        "clipboard unavailable from test compositor",
    ))));
    let (mut ready, watcher) = ingest::watch_clipboard(clipboard.clone(), queue, settings, stop_rx);
    assert!(
        matches!(next(&mut events).await, Event::Rejected { source: Source::Clipboard, error }
        if error.to_string().contains("clipboard unavailable from test compositor"))
    );
    assert!(!*ready.borrow());

    *clipboard.0.lock().unwrap() = Ok(r#"{"other":"unrelated clipboard text"}"#.into());
    tokio::time::timeout(Duration::from_secs(4), ready.wait_for(|&value| value))
        .await
        .unwrap()
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(1_150), events.recv())
            .await
            .is_err()
    );

    *clipboard.0.lock().unwrap() = Ok(r#"{"tag":"AUTO""#.into());
    assert!(
        matches!(next(&mut events).await, Event::Rejected { source: Source::Clipboard, error }
        if error.to_string().contains("EOF while parsing"))
    );
    tokio::time::timeout(Duration::from_secs(4), ready.wait_for(|&value| !value))
        .await
        .unwrap()
        .unwrap();

    *clipboard.0.lock().unwrap() = Ok(r#"{"tag":"AUTO","timestamp":150}"#.into());
    assert!(matches!(next(&mut events).await, Event::Started { .. }));
    assert!(matches!(
        next(&mut events).await,
        Event::Imported {
            source: Source::Clipboard,
            ..
        }
    ));
    assert_eq!(Database::open(path).unwrap().accounts().unwrap().len(), 1);
    tokio::time::timeout(Duration::from_secs(4), ready.wait_for(|&value| value))
        .await
        .unwrap()
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(1_150), events.recv())
            .await
            .is_err()
    );
    *clipboard.0.lock().unwrap() = Err("clipboard read error after import");
    tokio::time::timeout(Duration::from_secs(4), ready.wait_for(|&value| !value))
        .await
        .unwrap()
        .unwrap();
    *clipboard.0.lock().unwrap() = Ok("otro texto".into());
    tokio::time::timeout(Duration::from_secs(4), ready.wait_for(|&value| value))
        .await
        .unwrap()
        .unwrap();
    stop.send(true).unwrap();
    watcher.await.unwrap();
    worker.await.unwrap();
}
