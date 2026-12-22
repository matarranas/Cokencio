use super::*;
use serde_json::json;
use std::collections::BTreeSet;

fn rules() -> Rules {
    serde_json::from_str(include_str!("../../../defaults/reglas_juego.json")).expect("rules")
}

fn capture(value: serde_json::Value) -> Capture {
    serde_json::from_value(value).expect("capture")
}

#[test]
fn medal_shop_has_its_own_deadline_and_sync_version() {
    let rules = rules();
    let mut state = DomainState::default();
    let capture = capture(json!({"tag":"A","timestamp":100}));
    let tag = capture.tag().clone();
    let now = UnixMillis(100_000);
    state
        .import(capture, &rules, &Catalog::new(), now)
        .expect("import");
    state
        .apply_edit(&tag, Edit::MedalShop(Some(MEDAL_SHOP_WEEK_MINUTES)), now)
        .expect("start");
    let due = UnixMillis(now.0 + 604_800_000);
    let local = &state.accounts()[&tag].metadata;
    let mut remote = Metadata::default();
    remote
        .apply(Edit::Tracker(Tracker::Forge, Some(due)), now)
        .expect("edit forge");
    let merged = local.merge(&remote).expect("merge distinct fields");
    assert_eq!(merged.medal_shop_at, Some(due));
    assert_eq!(merged.trackers.get(&Tracker::Forge), Some(&due));
    let alerts = schedule_alerts(state.alert_targets(&rules).expect("targets"), &[15]);
    assert_eq!(alerts.len(), 1);
    let alert = alerts.first().expect("medal shop reminder");
    assert_eq!(alert.target.source, AlertSource::MedalShop);
    assert_eq!(alert.scheduled, due);
    let adjusted_minutes = 24 * 60 + 3 * 60 + 27;
    state
        .apply_edit(&tag, Edit::MedalShop(Some(adjusted_minutes)), now)
        .expect("adjust active reminder");
    let adjusted_due = UnixMillis(now.0 + i64::from(adjusted_minutes) * MINUTE);
    assert_eq!(
        state.accounts()[&tag].metadata.medal_shop_at,
        Some(adjusted_due)
    );
    assert_eq!(
        state.apply_edit(
            &tag,
            Edit::MedalShop(Some(MEDAL_SHOP_WEEK_MINUTES + 1)),
            now
        ),
        Err(DomainError::QuickTimer)
    );
    assert_eq!(
        state.alert_targets(&rules).expect("adjusted target")[0].due,
        adjusted_due
    );
    state
        .apply_edit(&tag, Edit::MedalShop(None), due)
        .expect("cancel");
    assert!(state
        .alert_targets(&rules)
        .expect("targets after cancel")
        .is_empty());
}

#[test]
fn night_maximum_requires_complete_roster_at_exact_levels() {
    let mut document: serde_json::Value =
        serde_json::from_str(include_str!("../../../defaults/reglas_juego.json")).expect("rules");
    document["groups"]["nightBuilders"]["maxima"] = json!({
        "buildings2": {"10": {"level": 5, "count": 2}, "20": {"level": 3, "count": 1}},
        "traps2": {},
        "heroes2": {}
    });
    let rules: Rules = serde_json::from_value(document).expect("rules");
    rules.validate().expect("valid roster");
    let group = &rules.groups["nightBuilders"];
    for (items, expected) in [
        (
            json!([{"data":10,"lvl":5,"cnt":2},{"data":20,"lvl":3}]),
            true,
        ),
        (json!([{"data":10,"lvl":5},{"data":20,"lvl":3}]), false),
        (json!([{"data":10,"lvl":5,"cnt":2}]), false),
        (
            json!([{"data":10,"lvl":4,"cnt":2},{"data":20,"lvl":3}]),
            false,
        ),
        (
            json!([{"data":10,"lvl":5,"cnt":2},{"data":20,"lvl":3},{"data":21,"lvl":1}]),
            false,
        ),
    ] {
        let value = capture(json!({"tag":"A","timestamp":1,"buildings2":items}));
        assert_eq!(value.group_at_maximum(group).expect("maximum"), expected);
        assert!(!value
            .group_at_maximum(&rules.groups["starLab"])
            .expect("missing roster"));
    }
}

#[test]
fn validates_and_preserves_capture_fields() {
    for invalid in [
        json!([]),
        json!({"tag":"##A","timestamp":1}),
        json!({"tag":"A","timestamp":0}),
        json!({"tag":"A","timestamp":1.5}),
        json!({"tag":"A","timestamp":9007199254740992u64}),
    ] {
        assert!(serde_json::from_value::<Capture>(invalid).is_err());
    }
    let value = capture(json!({"tag":"abc","timestamp":"001","future":{"mystery":true}}));
    assert_eq!(value.tag().as_str(), "#ABC");
    assert_eq!(value.captured_at(), UnixMillis(SECOND));
    assert_eq!(
        serde_json::to_value(value).expect("serialize")["future"]["mystery"],
        true
    );
}

#[test]
fn additive_projection_uses_earliest_millisecond() {
    let projection = Projection {
        captured_at: UnixMillis(1000),
        nominal_ms: 111,
        potion: Boost {
            duration_ms: 10,
            extra: 9,
        },
        snack: Boost {
            duration_ms: 20,
            extra: 1,
        },
        helper: HelperWork::default(),
    };
    assert_eq!(projection.work(10), 110);
    assert_eq!(projection.work(11), 112);
    assert_eq!(projection.finish(), Ok(UnixMillis(1011)));
    assert_eq!(projection.expected(UnixMillis(999)), 111);
    assert_eq!(projection.expected(UnixMillis(1011)), -1);
}

#[test]
fn recurrence_accounts_for_initial_shift_and_cooldown() {
    let helper = HelperWork {
        active_ms: 10,
        cooldown_ms: 20,
        extra: Some(2),
        recurrence: Some(Recurrence::new(10, 30).expect("recurrence")),
    };
    assert_eq!(helper.active_time(19), 10);
    assert_eq!(helper.active_time(23), 13);
    assert_eq!(helper.active_time(55), 25);
    assert_eq!(helper.status(23, false), HelperStatus::Working(7));
    assert_eq!(helper.status(33, false), HelperStatus::Resting(17));
    assert_eq!(helper.status(55, true), HelperStatus::Free);
    assert_eq!(
        HelperWork {
            recurrence: None,
            ..helper
        }
        .active_time(55),
        10
    );
}

#[test]
fn quick_times_and_reported_clock_cooldown() {
    let now = UnixMillis(5);
    assert!(quick_timer(UnixMillis(0), "2301").is_err());
    assert_eq!(
        quick_timer(UnixMillis(0), "2300").expect("23 hours"),
        Some(UnixMillis(82_800_000))
    );
    assert_eq!(
        quick_timer(now, "0090"),
        Ok(Some(UnixMillis(5 + 90 * MINUTE)))
    );
    for value in ["2359", "23.59"] {
        assert_eq!(
            quick_timer_for(Tracker::Star, now, value),
            Ok(Some(UnixMillis(now.0 + 23 * HOUR + 59 * MINUTE)))
        );
    }
    for value in ["2360", "24.00", "23.60"] {
        assert!(quick_timer_for(Tracker::Star, now, value).is_err());
    }
    for tracker in [Tracker::Forge, Tracker::Clock] {
        assert!(quick_timer_for(tracker, now, "2359").is_err());
    }
    assert_eq!(quick_timer(now, ""), Ok(None));
    assert_eq!(quick_timer(now, "1:30"), Err(DomainError::QuickTimer));
    assert_eq!(quick_timer_23h(now), Ok(UnixMillis(5 + 23 * HOUR)));
    let mut account = Account {
        capture: capture(json!({"tag":"A","timestamp":100,"boosts":{"clocktower_cooldown":25}})),
        metadata: Metadata::default(),
    };
    assert_eq!(
        account.tracker(Tracker::Clock, &rules()),
        Ok(Some(UnixMillis(125_000)))
    );
    account
        .metadata
        .apply(
            Edit::Tracker(Tracker::Clock, Some(UnixMillis(200_000))),
            UnixMillis(110_000),
        )
        .expect("manual clock");
    assert_eq!(
        account.tracker(Tracker::Clock, &rules()),
        Ok(Some(UnixMillis(200_000)))
    );
    account.capture =
        capture(json!({"tag":"A","timestamp":115,"boosts":{"clocktower_cooldown":10}}));
    assert_eq!(
        account.tracker(Tracker::Clock, &rules()),
        Ok(Some(UnixMillis(125_000)))
    );
}

#[test]
fn lab_boost_subtracts_only_its_extra_work_from_the_deadline() {
    let rules = rules();
    let capture = capture(json!({
        "tag": "A", "timestamp": 1,
        "boosts": {"lab_boost": 4 * 3600},
        "units": [{"data": 10, "lvl": 1, "timer": (7 * 24 + 16) * 3600}],
        "units2": [{"data": 11, "lvl": 1, "timer": 3600}]
    }));
    let [potion, snack] = capture
        .group_boosts(&rules.groups["lab"], &rules)
        .expect("boosts");
    assert_eq!(potion.remaining(HOUR as u64), (3 * HOUR) as u64);
    assert_eq!(potion.remaining((4 * HOUR) as u64), 0);
    assert_eq!(snack.remaining(0), 0);
    let upgrades = capture.upgrades(&rules).expect("upgrades");
    assert_eq!(upgrades[0].id.group, "lab");
    assert_eq!(
        upgrades[0].finish,
        UnixMillis(SECOND + (3 * 24 + 20) * HOUR)
    );
    assert_eq!(upgrades[1].id.group, "starLab");
    assert_eq!(upgrades[1].projection.potion.remaining(0), 0);
    assert_eq!(upgrades[1].finish, UnixMillis(SECOND + HOUR));
}

#[test]
fn projects_nested_upgrades_and_counts_only_inventory_parents() {
    let sample = capture(json!({
        "tag":"A","timestamp":100,
        "buildings":[{"data":4,"cnt":3,"modules":[{"data":5,"timer":100,"helper_timer":4}]}],
        "boosts":{"builder_boost":5,"snack_builder":10},
        "helpers":[{"data":93000000,"lvl":2}]
    }));
    let rules = rules();
    let upgrades = sample.upgrades(&rules).expect("upgrades");
    assert_eq!(upgrades[0].id.path, [GameId(4), GameId(5)]);
    assert_eq!(upgrades[0].projection.work(5_000), 63_000);
    let inventory = capture_inventory(&sample, &rules).expect("inventory");
    assert_eq!(inventory[0].quantity(None), 3);
    assert_eq!(inventory.len(), 1);
}

#[test]
fn inventory_only_includes_upgradeable_progress_categories() {
    let rules = rules();
    let sample = capture(json!({
        "tag": "A", "timestamp": 100,
        "buildings": [
            {"data": 1000008, "lvl": 1},
            {"data": 1000064, "lvl": 1},
            {"data": 18009999, "lvl": 1},
            {"data": 1000098}
        ],
        "buildings2": [{"data": 1000034, "lvl": 1}],
        "traps": [{"data": 12000000, "lvl": 1}],
        "heroes": [{"data": 28000000, "lvl": 1}],
        "guardians": [{"data": 107000000, "lvl": 1}],
        "pets": [{"data": 73000000, "lvl": 1}],
        "decos": [{"data": 18009999, "lvl": 1}],
        "skins": [52000000],
        "emotes": [126000000],
        "sceneries": [60000000],
        "house_parts": [82000000],
        "units": [{"data": 4000000, "lvl": 1}]
    }));
    let ids: std::collections::BTreeSet<_> = capture_inventory(&sample, &rules)
        .expect("inventory")
        .iter()
        .map(|row| row.id.0)
        .collect();
    assert_eq!(
        ids,
        [1000008, 1000034, 12000000, 28000000, 73000000, 107000000].into()
    );
}

#[test]
fn comparison_checks_thresholds_ambiguity_growth_and_maintenance() {
    let rules = rules();
    let catalog = Catalog::new();
    let before =
        capture(json!({"tag":"A","timestamp":100,"buildings":[{"data":1,"lvl":2,"timer":500}]}));
    let project = before.upgrades(&rules).expect("before");
    let context = AuditContext {
        rules: &rules,
        catalog: &catalog,
        account_name: "A",
        maintenance: &[],
        recent_drifts: &[],
        previous_inventory: None,
    };
    let compare = |timestamp, buildings| {
        let next = capture(json!({"tag":"A","timestamp":timestamp,"buildings":buildings}));
        let upgrades = next.upgrades(&rules).expect("upgrades");
        context
            .compare(&before, &next, &project, &upgrades)
            .expect("compare")
    };
    let observed = json!([{"data":1,"lvl":2,"timer":349}]);
    let drift = compare(131, observed.clone()).drifts;
    assert_eq!(drift[0].difference_ms, 120_000);
    assert!(compare(130, observed).drifts.is_empty());
    assert!(compare(131, json!([{"data":1,"lvl":2,"timer":350}]))
        .drifts
        .is_empty());
    assert!(
        compare(131, json!([{"data":1,"lvl":2,"timer":300,"cnt":2}]))
            .drifts
            .is_empty()
    );
    let result = compare(131, json!([{"data":1,"lvl":3}]));
    assert_eq!(result.transitions[0].kind, TransitionKind::Completed);
    let accelerated = capture(json!({
        "tag":"A","timestamp":131,"boosts":{"builder_boost":3600},
        "buildings":[{"data":1,"lvl":2,"timer":349}]
    }));
    let result = context
        .compare(
            &before,
            &accelerated,
            &project,
            &accelerated.upgrades(&rules).expect("accelerated upgrades"),
        )
        .expect("compare changed acceleration");
    assert!(result.drifts.is_empty());
    let corrected = [InventoryRow {
        category: "buildings".into(),
        id: GameId(1),
        levels: vec![LevelCount {
            level: Some(Level(2)),
            count: 2,
        }],
    }];
    let context_with_inventory = AuditContext {
        previous_inventory: Some(&corrected),
        ..context
    };
    let observed =
        capture(json!({"tag":"A","timestamp":131,"buildings":[{"data":1,"lvl":2,"timer":349}]}));
    assert!(context_with_inventory
        .compare(
            &before,
            &observed,
            &project,
            &observed.upgrades(&rules).expect("observed upgrades")
        )
        .expect("compare corrected inventory")
        .drifts
        .is_empty());
    let next =
        capture(json!({"tag":"A","timestamp":132,"buildings":[{"data":1,"lvl":2,"timer":300}]}));
    let upgrades = next.upgrades(&rules).expect("upgrades");
    let maintenance =
        [Maintenance::new(UnixMillis(100_001), UnixMillis(100_002)).expect("interval")];
    for context in [
        AuditContext {
            recent_drifts: &drift,
            ..context
        },
        AuditContext {
            maintenance: &maintenance,
            ..context
        },
    ] {
        assert!(context
            .compare(&before, &next, &project, &upgrades)
            .expect("compare")
            .drifts
            .is_empty());
    }
}

#[test]
fn sync_merges_disjoint_fields_and_resolves_ties_in_both_directions() {
    let mut left = Metadata::default();
    let mut right = Metadata::default();
    let now = UnixMillis(12);
    left.apply(Edit::Name("Zulu".into()), now).expect("edit");
    right.apply(Edit::Name("Alfa".into()), now).expect("edit");
    right.apply(Edit::MuteAlerts(true), now).expect("edit");
    let merged = left.merge(&right).expect("merge");
    assert_eq!(merged, right.merge(&left).expect("reverse merge"));
    assert_eq!(merged, merged.merge(&merged).expect("idempotent"));
    assert_eq!(merged.custom_name, "Zulu");
    assert!(merged.mute_alerts);
    assert_eq!(
        serde_json::from_value::<Metadata>(serde_json::to_value(&merged).expect("serialize"))
            .expect("deserialize"),
        merged
    );
}

#[test]
fn import_is_atomic_and_expiry_is_reported_once() {
    let rules = rules();
    let catalog = Catalog::new();
    let before = capture(
        json!({"tag":"A","timestamp":100,"buildings":[{"data":1,"lvl":2,"timer":31,"cnt":2}]}),
    );
    let tag = before.tag().clone();
    let mut state = DomainState::default();
    let now = UnixMillis(131_000);
    state
        .import(before.clone(), &rules, &catalog, now)
        .expect("import");
    state
        .apply_edit(&tag, Edit::Name("Local".into()), now)
        .expect("edit");
    assert_eq!(
        state.import(before, &rules, &catalog, now),
        Err(DomainError::StaleCapture)
    );
    let invalid = capture(json!({"tag":"A","timestamp":101,"buildings":[{"data":1,"cnt":0}]}));
    assert!(state.import(invalid, &rules, &catalog, now).is_err());
    assert_eq!(state.accounts()[&tag].display_name(), "Local");
    assert_eq!(state.tick(now, &rules).expect("tick")[0].1.count, 2);
    assert!(state.tick(now, &rules).expect("repeat").is_empty());
}

#[test]
fn inventory_moves_only_unreserved_stock_for_current_capture() {
    let rules = rules();
    let catalog = Catalog::new();
    let before = capture(json!({"tag":"A","timestamp":100,"buildings":[
        {"data":1,"lvl":2,"timer":31,"cnt":2}, {"data":1,"lvl":2}
    ]}));
    let tag = before.tag().clone();
    let now = UnixMillis(100_000);
    let mut state = DomainState::default();
    state.import(before, &rules, &catalog, now).expect("import");
    let correction = |count| InventoryCorrection {
        category: "buildings".into(),
        id: GameId(1),
        from: Some(Level(2)),
        to: Some(Level(3)),
        count,
    };
    assert_eq!(
        state.correct_inventory(&tag, &rules, correction(2)),
        Err(DomainError::Inventory)
    );
    state
        .correct_inventory(&tag, &rules, correction(1))
        .expect("move");
    assert_eq!(
        state.inventory(&tag, &rules).expect("inventory")[0].quantity(Some(Level(3))),
        1
    );
    let after =
        capture(json!({"tag":"A","timestamp":101,"buildings":[{"data":1,"lvl":2,"cnt":3}]}));
    state.import(after, &rules, &catalog, now).expect("import");
    assert_eq!(
        state.inventory(&tag, &rules).expect("inventory")[0].quantity(Some(Level(3))),
        0
    );
}

#[test]
fn alert_gate_groups_due_alerts_and_skips_star() {
    let target = |name: &str, source, due| AlertTarget {
        account: Tag::new(name).expect("account"),
        element: name.into(),
        source,
        due: UnixMillis(due),
    };
    let schedule = schedule_alerts(
        [
            target("A", AlertSource::MainUpgrade, 60_000),
            target("B", AlertSource::Forge, 60_500),
            target("C", AlertSource::Clock, 61_000),
            target("D", AlertSource::Star, 61_000),
        ],
        &[1, 1],
    );
    assert_eq!(schedule.len(), 4);
    let mut gate = AlertGate::default();
    let muted = BTreeSet::new();
    let mut dispatch = |at| {
        gate.dispatch(&schedule, UnixMillis(at), 2, &muted, false, true)
            .expect("dispatch")
    };
    assert_eq!(dispatch(60_000).len(), 1);
    assert!(dispatch(61_000).is_empty());
    assert_eq!(dispatch(62_000).len(), 2);
    assert!(dispatch(63_000).is_empty());
}
