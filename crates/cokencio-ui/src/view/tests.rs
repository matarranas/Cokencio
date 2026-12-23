use super::*;
use crate::runtime::{self, Device, Paths, Platform};
use cokencio_storage::{drive::TokenVault, ingest::Clipboard, Database, ExternalFiles};
use egui::{Event, FullOutput, Modifiers, PointerButton, RawInput, Rect, Shape};
use std::{io, path::Path, sync::Arc, thread};
use tempfile::tempdir;

struct ClipboardUnavailable;

impl Clipboard for ClipboardUnavailable {
    fn text(&self) -> io::Result<Option<String>> {
        Err(io::Error::other("clipboard test failure"))
    }
}

impl Device for ClipboardUnavailable {
    fn clipboard(&self) -> Arc<dyn Clipboard> {
        Arc::new(Self)
    }
    fn vault(&self) -> Arc<dyn TokenVault> {
        panic!("Drive is not exercised in this test")
    }
    fn open_url(&self, _: &url::Url) -> crate::Result<()> {
        panic!("No browser needed")
    }
    fn copy(&self, _: &str, _: Option<&str>) -> crate::Result<()> {
        panic!("Copy is not exercised")
    }
}

fn frame(app: &mut App, ctx: &Context, events: Vec<Event>) -> FullOutput {
    frame_at(app, ctx, events, None)
}

fn frame_at(app: &mut App, ctx: &Context, events: Vec<Event>, time: Option<f64>) -> FullOutput {
    let modifiers = events
        .iter()
        .find_map(|event| match event {
            Event::PointerButton { modifiers, .. } | Event::Key { modifiers, .. } => {
                Some(*modifiers)
            }
            _ => None,
        })
        .unwrap_or_default();
    let raw = RawInput {
        screen_rect: Some(Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 2200.0),
        )),
        events,
        modifiers,
        time,
        ..Default::default()
    };
    ctx.run(raw, |ctx| app.render(ctx))
}

fn text_rect(shape: &Shape, find: &str, exact: bool) -> Option<Rect> {
    match shape {
        Shape::Text(text)
            if if exact {
                text.galley.job.text == find
            } else {
                text.galley.job.text.contains(find)
            } =>
        {
            Some(text.galley.rect.translate(text.pos.to_vec2()))
        }
        Shape::Vec(items) => items.iter().find_map(|item| text_rect(item, find, exact)),
        _ => None,
    }
}

fn locate(output: &FullOutput, value: &str, exact: bool) -> Option<Rect> {
    output.shapes.iter().find_map(|shape| {
        text_rect(&shape.shape, value, exact).filter(|rect| shape.clip_rect.contains(rect.center()))
    })
}

fn click(app: &mut App, ctx: &Context, label: &str) {
    let output = frame(app, ctx, Vec::new());
    let pos = locate(&output, label, true)
        .unwrap_or_else(|| panic!("missing {label}"))
        .center();
    for pressed in [true, false] {
        frame(
            app,
            ctx,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
}

fn wait_text(app: &mut App, ctx: &Context, text: &str) -> FullOutput {
    let start = Instant::now();
    loop {
        let output = frame(app, ctx, Vec::new());
        if locate(&output, text, false).is_some() {
            return output;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "missing {text:?} on {:?}: {:?}",
            app.page,
            app.errors
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn direct_tabs_render_sixteen_rows_after_paste_and_file_import() {
    let profile = tempdir().expect("temporary profile");
    let defaults = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../defaults");
    let files = ExternalFiles::initialize(profile.path(), &defaults).expect("templates");
    let mut config = files.load_config().expect("config");
    config.auto_listen = false;
    files.save_config(&config).expect("manual mode");
    let mut local_catalog = files.load_catalog().expect("catalog");
    local_catalog.insert(
        GameId(8_000_000),
        "Obstáculo de la aldea principal 000".into(),
    );
    local_catalog.insert(
        GameId(1_000_009),
        "Edificio de la aldea principal 009".into(),
    );
    local_catalog.insert(GameId(1_000_006), "Cuartel personalizado".into());
    files
        .save_catalog(&local_catalog)
        .expect("legacy obstacle name");
    let mut legacy_rules: serde_json::Value = serde_json::from_slice(
        &std::fs::read(defaults.join("reglas_juego.json")).expect("bundled rules"),
    )
    .expect("legacy rules");
    legacy_rules["inventoryCategories"] = serde_json::json!(["buildings", "buildings2", "decos"]);
    files
        .save_rules(&legacy_rules)
        .expect("save previous profile inventory preferences");
    {
        use cokencio_domain::{AlertHistoryEntry, AlertSource, AlertTarget, UnixMillis};
        let mut db =
            Database::open(profile.path().join("cokencio.sqlite")).expect("history database");
        let entries: Vec<_> = [
            ("HISTORY", AlertSource::Forge),
            ("HISTORY", AlertSource::Star),
            ("A00", AlertSource::Forge),
            ("A00", AlertSource::Star),
            ("A00", AlertSource::Clock),
        ]
        .into_iter()
        .map(|(tag, source)| AlertHistoryEntry {
            at: UnixMillis(2_000),
            target: AlertTarget {
                account: Tag::new(tag).expect("tag"),
                element: String::new(),
                source,
                due: UnixMillis(2_000),
            },
            count: None,
            warning_minutes: None,
        })
        .collect();
        assert_eq!(
            db.append_alert_history(entries.clone())
                .expect("save history")
                .len(),
            5
        );
        assert!(db
            .append_alert_history(entries)
            .expect("duplicate history")
            .is_empty());
    }
    let ctx = Context::default();
    ctx.set_theme(egui::Theme::Light);
    let wake = ctx.clone();
    let channel = runtime::start(
        Paths {
            data: profile.path().into(),
            defaults,
        },
        Arc::new(ClipboardUnavailable),
        Platform::Desktop,
        move || wake.request_repaint(),
    )
    .expect("worker");
    let mut app = App::new(&ctx, channel, false);
    assert_eq!(ctx.theme(), egui::Theme::Dark);
    let start = Instant::now();
    while app.channel.snapshots.borrow().is_none() {
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(5));
    }

    let initial = frame(&mut app, &ctx, Vec::new());
    for (_, tab) in TABS {
        assert!(locate(&initial, tab, true).is_some());
    }
    assert!(locate(&initial, "Menú", false).is_none());
    assert!(locate(&initial, "Alertas", true).is_none());
    assert!(locate(&initial, "Ruta del archivo JSON", false).is_none());
    assert!(locate(&initial, "Importar", true).is_none());
    let mut automatic = (**app.channel.snapshots.borrow().as_ref().expect("snapshot")).clone();
    automatic.config.auto_listen = true;
    automatic.clipboard_ready = true;
    let toolbar = Context::default();
    let output = toolbar.run(RawInput::default(), |ctx| app.bar(ctx, Some(&automatic)));
    assert!(locate(&output, "Pegar", true).is_none());
    automatic.config.smart_paste = false;
    let output = toolbar.run(RawInput::default(), |ctx| app.bar(ctx, Some(&automatic)));
    assert!(locate(&output, "Pegar", true).is_some());
    let narrow = RawInput {
        screen_rect: Some(Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(440.0, 240.0),
        )),
        ..Default::default()
    };
    let _ = toolbar.run(narrow.clone(), |ctx| app.bar(ctx, Some(&automatic)));
    let output = toolbar.run(narrow, |ctx| app.bar(ctx, Some(&automatic)));
    assert!(locate(&output, "Drive · Sin conexión", true).is_some());
    assert!(locate(&output, "Pegar", true).is_some());
    let catalog = app
        .channel
        .snapshots
        .borrow()
        .clone()
        .expect("snapshot")
        .catalog
        .clone();
    assert_eq!(catalog[&GameId(1_000_009)], "Torre de arqueras");
    assert_eq!(catalog[&GameId(1_000_006)], "Cuartel personalizado");

    click(&mut app, &ctx, "Historial");
    assert!(app.alert_history);
    click(&mut app, &ctx, "Próximos avisos");
    wait_text(&mut app, &ctx, "Abrir laboratorio de alertas");
    let mut schedule = (**app.channel.snapshots.borrow().as_ref().expect("snapshot")).clone();
    let next = cokencio_domain::UnixMillis(schedule.now.0 + 3_600_000);
    schedule.alerts = Arc::new(
        [cokencio_domain::Alert {
            scheduled: next,
            target: cokencio_domain::AlertTarget {
                account: Tag::new("HISTORY").expect("account tag"),
                element: serde_json::to_string(&Tracker::Forge).expect("timer"),
                source: cokencio_domain::AlertSource::Forge,
                due: next,
            },
            tone: cokencio_domain::Tone::Principal,
            warning_minutes: None,
        }]
        .into_iter()
        .collect(),
    );
    let scheduled = Context::default().run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(360.0, 500.0),
            )),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                sheets::alert_history(&mut app, ui, &schedule);
            });
        },
    );
    let columns = ["Tiempo", "Cuenta", "Actividad"]
        .map(|label| locate(&scheduled, label, true).expect("schedule column"));
    assert!(columns
        .windows(2)
        .all(|pair| pair[0].right() < pair[1].left()));
    let forge = locate(&scheduled, "Forja", true).expect("scheduled timer name");
    assert!((forge.right() - columns[2].right()).abs() < 2.0);
    assert!(locate(&scheduled, "Vencimiento", false).is_none());
    click(&mut app, &ctx, "Notificaciones");
    app.alert_filter = [sheets::AlertKind::Bonus, sheets::AlertKind::Pets]
        .into_iter()
        .collect();
    let history = frame(&mut app, &ctx, Vec::new());
    assert!(locate(&history, "#HISTORY", true).is_some());
    assert!(locate(&history, "Historial de alertas", true).is_some());
    assert!(locate(&history, "Ampliar", true).is_none());
    assert!(locate(&history, "Cerrar", true).is_none());
    let snapshot = app.channel.snapshots.borrow().clone().expect("snapshot");
    app.selected_alerts.extend(
        snapshot
            .alert_history
            .iter()
            .filter(|entry| entry.target.account.as_str() == "#HISTORY")
            .map(|entry| entry.key()),
    );
    click(&mut app, &ctx, "Limpiar seleccionadas");
    let start = Instant::now();
    loop {
        let output = frame(&mut app, &ctx, Vec::new());
        if locate(&output, "#HISTORY", true).is_none() {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "filtered dismissal"
        );
        thread::sleep(Duration::from_millis(5));
    }
    let reopened =
        Database::open(profile.path().join("cokencio.sqlite")).expect("history database");
    let remaining = reopened.alert_history().expect("filtered history");
    assert_eq!(remaining.len(), 4);
    assert_eq!(
        remaining[0].target.source,
        cokencio_domain::AlertSource::Forge
    );
    click(&mut app, &ctx, "Historial");
    assert!(!app.alert_history);

    click(&mut app, &ctx, "Ajustes");
    click(&mut app, &ctx, "Mostrar siempre el botón Pegar");
    click(&mut app, &ctx, "Mostrar Radar");
    click(&mut app, &ctx, "Guardar ajustes");
    let start = Instant::now();
    loop {
        let output = frame(&mut app, &ctx, Vec::new());
        if locate(&output, "Radar", true).is_none() {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "hide Radar");
        thread::sleep(Duration::from_millis(5));
    }
    let config: cokencio_storage::Config = serde_json::from_reader(
        std::fs::File::open(profile.path().join("config.json")).expect("saved config"),
    )
    .expect("read saved config");
    assert!(!Page::Radar.visible(&config));
    assert!(Page::Inventory.visible(&config));
    assert!(!config.smart_paste);
    click(&mut app, &ctx, "Mostrar Radar");
    click(&mut app, &ctx, "Guardar ajustes");
    wait_text(&mut app, &ctx, "Radar");
    click(&mut app, &ctx, "Cuentas");

    click(&mut app, &ctx, "Pegar");
    wait_text(&mut app, &ctx, "Pegar del portapapeles");
    click(&mut app, &ctx, "Pegar del portapapeles");
    wait_text(&mut app, &ctx, "clipboard test failure");
    frame(
        &mut app,
        &ctx,
        vec![Event::Paste(r#"{"tag":"PREVIOUS","timestamp":100}"#.into())],
    );
    let large_json = format!(
        "{{\"tag\":\"A00\",\"name\":\"Villa 00\",\"timestamp\":100{} }}",
        "\n".repeat(2_500)
    );
    frame(&mut app, &ctx, vec![Event::Paste(large_json)]);
    click(&mut app, &ctx, "Importar JSON");
    wait_text(&mut app, &ctx, "#A00");
    click(&mut app, &ctx, "Pegar");
    frame(
        &mut app,
        &ctx,
        vec![Event::Paste(r#"{"tag":"INVALID","timestamp":"#.to_owned())],
    );
    click(&mut app, &ctx, "Importar JSON");
    wait_text(&mut app, &ctx, "EOF while parsing");
    app.dialog = None;

    click(&mut app, &ctx, "Pegar");
    frame(
        &mut app,
        &ctx,
        vec![Event::Paste(
            r#"{"tag":"INVALID","timestamp":100,"buildings":[{"data":"wrong"}]}"#.into(),
        )],
    );
    click(&mut app, &ctx, "Importar JSON");
    wait_text(&mut app, &ctx, "buildings[0]");
    app.dialog = None;

    let connection =
        rusqlite::Connection::open(profile.path().join("cokencio.sqlite")).expect("connection");
    connection.execute_batch(
        "CREATE TRIGGER simulate_write_error BEFORE INSERT ON accounts WHEN new.tag = '#SQLFAIL'
         BEGIN SELECT RAISE(ABORT, 'simulated SQLite write error'); END;",
    ).expect("write trigger");
    click(&mut app, &ctx, "Pegar");
    frame(
        &mut app,
        &ctx,
        vec![Event::Paste(r#"{"tag":"SQLFAIL","timestamp":100}"#.into())],
    );
    click(&mut app, &ctx, "Importar JSON");
    wait_text(&mut app, &ctx, "simulated SQLite write error");
    app.dialog = None;

    let master = profile.path().join("cuentas_coc_web.json");
    let accounts: serde_json::Map<_, _> = (1..16)
        .map(|index| {
            (
                format!("A{index:02}"),
                serde_json::json!({"name":format!("Villa {index:02}"), "timestamp":100}),
            )
        })
        .collect();
    std::fs::write(
        &master,
        serde_json::to_vec(&serde_json::json!({"cuentas":accounts})).expect("encode"),
    )
    .expect("master file");
    click(&mut app, &ctx, "Ajustes");
    click(&mut app, &ctx, "Datos y Drive");
    click(&mut app, &ctx, "Migrar cuentas anteriores");
    if let Some(Dialog::File { path, .. }) = &mut app.dialog {
        *path = master.display().to_string();
    }
    click(&mut app, &ctx, "Importar");
    wait_text(&mut app, &ctx, "16 cuentas");
    app.errors.clear();
    let grid = wait_text(&mut app, &ctx, "Villa 15");
    for index in 0..16 {
        assert!(
            locate(&grid, &format!("Villa {index:02}"), true).is_some(),
            "missing grid account {index}"
        );
    }
    let medal_account = Tag::new("A00").expect("medal shop account");
    app.dialog = Some(Dialog::Account(medal_account.clone(), None));
    wait_text(&mut app, &ctx, "Iniciar plazo de 7 días");
    click(&mut app, &ctx, "Iniciar plazo de 7 días");
    wait_text(&mut app, &ctx, "Reiniciar 7 días");
    click(&mut app, &ctx, "Editar tiempo");
    let period = (24 + 3) * 3_600_000 + 27 * 60_000;
    frame(&mut app, &ctx, vec![Event::Paste("01:00:00".into())]);
    let editor = |app: &App| match &app.dialog {
        Some(Dialog::Account(_, Some(time))) => time.join(":"),
        _ => panic!("medal time editor"),
    };
    assert_eq!(editor(&app), "01:00:00");
    click(&mut app, &ctx, "00");
    frame(&mut app, &ctx, vec![Event::Text("03".into())]);
    assert_eq!(editor(&app), "01:03:00");
    frame(&mut app, &ctx, Vec::new());
    frame(&mut app, &ctx, vec![Event::Text("27".into())]);
    assert_eq!(editor(&app), "01:03:27");
    let before_save = cokencio_storage::utc_now().expect("before saving the deadline");
    click(&mut app, &ctx, "Guardar plazo");
    let edited = wait_text(&mut app, &ctx, "01:03:27");
    assert!(locate(&edited, "Editar tiempo", true).is_some());
    let saved = reopened.accounts().expect("persisted medal timer");
    let deadline = saved
        .iter()
        .find(|account| account.capture.tag() == &medal_account)
        .and_then(|account| account.metadata.medal_shop_at)
        .expect("adjusted deadline");
    assert_eq!(
        saved
            .iter()
            .filter(|account| account.metadata.medal_shop_at.is_some())
            .count(),
        1
    );
    assert!((deadline.0 - before_save.0 - period as i64).abs() < 5_000);
    app.dialog = None;
    click(&mut app, &ctx, "Radar");
    let output = wait_text(&mut app, &ctx, "Próximo en terminar");
    for index in 0..16 {
        assert!(
            locate(&output, &format!("Villa {index:02}"), true).is_some(),
            "missing account {index}"
        );
    }
    let (restore, requests) = std::sync::mpsc::channel();
    app.desktop(requests, WindowAction::default, true);
    let mut close = RawInput::default();
    close
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .expect("root viewport")
        .events
        .push(egui::ViewportEvent::Close);
    let commands = ctx.run(close, |ctx| app.lifecycle(ctx)).viewport_output;
    let commands = &commands[&egui::ViewportId::ROOT].commands;
    assert!(commands.contains(&egui::ViewportCommand::CancelClose));
    assert!(commands.contains(&egui::ViewportCommand::Visible(false)));
    app.native
        .as_mut()
        .expect("desktop integration")
        .hide_on_minimize = true;
    let viewport_commands = |app: &mut App, minimized| {
        let mut input = RawInput::default();
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .expect("root viewport")
            .minimized = minimized;
        ctx.run(input, |ctx| app.lifecycle(ctx))
            .viewport_output
            .remove(&egui::ViewportId::ROOT)
            .expect("root viewport commands")
            .commands
    };
    restore.send(()).expect("relaunch the application");
    let reopened = viewport_commands(&mut app, Some(true));
    assert!(reopened.contains(&egui::ViewportCommand::Visible(true)));
    assert!(reopened.contains(&egui::ViewportCommand::Minimized(false)));
    assert!(reopened.contains(&egui::ViewportCommand::Focus));
    for stale in [Some(true), None, Some(true), Some(false)] {
        let commands = viewport_commands(&mut app, stale);
        assert!(!commands.contains(&egui::ViewportCommand::Visible(false)));
    }
    let commands = viewport_commands(&mut app, Some(true));
    assert!(commands.contains(&egui::ViewportCommand::Visible(false)));
    let accounts = Database::open(profile.path().join("cokencio.sqlite"))
        .expect("database")
        .accounts()
        .expect("accounts");
    assert_eq!(accounts.len(), 16);

    // The narrow layout must show every active upgrade and each full clock value.
    let timestamp = cokencio_storage::utc_now().expect("clock").0 / 1000;
    let capture = serde_json::json!({
        "tag": "A00", "name": "Villa 00", "timestamp": timestamp,
        "buildings": (1..=6).rev().map(|rank|
            serde_json::json!({"data": rank + 9000, "lvl": 1, "timer": 600 * rank,
                "helper_timer": if rank == 1 { 1800 } else { 0 }})
        ).chain([serde_json::json!({"data": 1000009, "lvl": 1})]).collect::<Vec<_>>(),
        "decos": [{"data": 18009999, "lvl": 1}],
        "traps": [{"data": 12000000, "lvl": 1}],
        "heroes2": [{"data": 28000007, "lvl": 1}],
        "guardians": [{"data": 107000000, "lvl": 1}],
        "boosts": {"lab_boost": 14_400, "builder_boost": 3600, "snack_builder": 1200},
        "units": [{"data": 9010, "lvl": 1, "timer": 4200}],
        "pets": [{"data": 9011, "lvl": 1, "timer": 4800}],
        "helpers": [
            {"data": 93000000, "lvl": 2},
            {"data": 93000001, "lvl": 2, "helper_cooldown": 6900},
            {"data": 93000002, "lvl": 2}
        ],
        "buildings2": [{"data": 9012, "lvl": 1, "timer": 5400}],
        "units2": [{"data": 9013, "lvl": 1, "timer": 4000}]
    });
    app.go(Page::Accounts);
    assert!(app.send(Command::ImportText(capture.to_string())));
    wait_text(&mut app, &ctx, "9006");
    app.go(Page::Inventory);
    app.selected = Some(Tag::new("A00").expect("inventory account"));
    let inventory = wait_text(&mut app, &ctx, "Edificios · Aldea nocturna");
    assert!(locate(&inventory, "Edificios · Aldea principal", true).is_some());
    assert!(locate(&inventory, "Corregir", true).is_some());
    assert!(locate(&inventory, "Defensas", true).is_some());
    for section in [
        "Trampas · Aldea principal",
        "Héroes · Aldea nocturna",
        "Guardianes",
        "Mascotas",
    ] {
        assert!(
            locate(&inventory, section, true).is_some(),
            "missing {section}"
        );
    }
    assert!(locate(&inventory, "18009999", true).is_none());
    assert!(locate(&inventory, "9010", true).is_none());

    app.go(Page::Catalog);
    app.search = "Obstáculo de la aldea principal 000".into();
    wait_text(&mut app, &ctx, "Sin coincidencias");

    app.search = "102000041".into();
    let catalog = wait_text(&mut app, &ctx, "Puesto de artesanía");
    let headings = [
        "Aldea principal",
        "Edificios",
        "Infraestructura y apoyo · 1",
    ]
    .map(|label| {
        locate(&catalog, label, true)
            .expect("catalog heading")
            .top()
    });
    assert!(headings.windows(2).all(|pair| pair[0] < pair[1]));
    let name = locate(&catalog, "Puesto de artesanía", true).expect("catalog name");
    let id = catalog
        .shapes
        .iter()
        .filter_map(|shape| text_rect(&shape.shape, "102000041", true))
        .find(|rect| (rect.center().y - name.center().y).abs() < 5.0)
        .expect("catalog id in result row");
    let edit = locate(&catalog, "Editar", true).expect("catalog edit");
    assert!(name.right() < id.left() && id.right() < edit.left());
    click(&mut app, &ctx, "Editar");
    assert!(matches!(
        app.dialog,
        Some(Dialog::Name {
            id: GameId(102000041),
            ..
        })
    ));
    app.dialog = None;
    app.search = "1000034".into();
    let night_catalog = wait_text(&mut app, &ctx, "Aldea nocturna");
    assert!(locate(&night_catalog, "Aldea principal", true).is_none());
    app.go(Page::Accounts);
    let mut snapshot = (**app.channel.snapshots.borrow().as_ref().expect("snapshot")).clone();
    let long_name = "Una mejora de nombre muy largo que ocupa más de una línea";
    Arc::make_mut(&mut snapshot.catalog).insert(cokencio_domain::GameId(9002), long_name.into());
    Arc::make_mut(&mut snapshot.villages)
        .retain(|village| matches!(village.account.capture.tag().as_str(), "#A00" | "#A01"));
    let village = Arc::make_mut(&mut snapshot.villages)
        .iter_mut()
        .find(|village| village.account.capture.tag().as_str() == "#A00")
        .expect("imported village");
    for (tracker, minutes) in [
        (Tracker::Forge, 61),
        (Tracker::Star, 122),
        (Tracker::Clock, 0),
    ] {
        village.trackers.insert(
            tracker,
            cokencio_domain::UnixMillis(snapshot.now.0 + minutes * 60_000),
        );
    }
    let tag = village.account.capture.tag().clone();
    let clocks = [9001, 9002].map(|id| {
        let upgrade = village
            .upgrades
            .iter()
            .find(|upgrade| upgrade.id.path.last() == Some(&cokencio_domain::GameId(id)))
            .expect("builder upgrade");
        crate::runtime::duration_text(upgrade.finish.0.abs_diff(snapshot.now.0))
    });
    let resting_id = cokencio_domain::GameId(93000001);
    let resting = match village.helper_status(
        resting_id,
        village.helpers[&resting_id],
        &snapshot.rules,
        snapshot.now,
    ) {
        cokencio_domain::HelperStatus::Resting(ms) => crate::runtime::duration_text(ms),
        status => panic!("expected resting helper, got {status:?}"),
    };
    let elapsed = snapshot
        .now
        .0
        .saturating_sub(village.account.capture.captured_at().0)
        .max(0) as u64;
    let lab_boost_time =
        crate::runtime::duration_text(village.group_boosts["lab"][0].remaining(elapsed));
    let narrow = Context::default();
    let output = narrow.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(640.0, 780.0),
            )),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| board::accounts(&mut app, ui, &snapshot));
        },
    );
    let radar = Context::default();
    app.radar_kind = board::RadarKind::Timers;
    let mut radar_frame = |snapshot: &Snapshot| {
        radar.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 780.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| board::radar(&mut app, ui, snapshot));
            },
        )
    };
    let radar_output = radar_frame(&snapshot);
    assert!(locate(&radar_output, "Ayud. lab", true).is_none());
    let helper_count_shown = |output: &FullOutput, value| {
        let header = locate(output, "Ayudantes", true).expect("helper column");
        let row = output
            .shapes
            .iter()
            .filter_map(|shape| text_rect(&shape.shape, "Villa 00", true))
            .find(|rect| rect.top() > header.bottom())
            .expect("account row");
        output.shapes.iter().any(|shape| {
            text_rect(&shape.shape, value, true).is_some_and(|rect| {
                (rect.center().x - header.center().x).abs() < 35.0
                    && (rect.center().y - row.center().y).abs() < 10.0
            })
        })
    };
    assert!(helper_count_shown(&radar_output, "1"));
    let mut helper_ready = snapshot.clone();
    Arc::make_mut(&mut helper_ready.villages)
        .iter_mut()
        .find(|village| village.account.capture.tag() == &tag)
        .expect("account with lab helper")
        .helpers
        .insert(resting_id, cokencio_domain::HelperWork::default());
    assert!(helper_count_shown(&radar_frame(&helper_ready), "2"));
    let forge = locate(&radar_output, "Forja", true).expect("upcoming timer");
    let clock = locate(&radar_output, "Reloj", true).expect("timer at expiry remains visible");
    let heading = locate(&radar_output, "Próximo en terminar", true).expect("upcoming header");
    assert!(clock.bottom() < heading.top() && heading.bottom() < forge.top());
    assert!(locate(&radar_output, "Terminados", true).is_none());
    assert_eq!(
        radar_output
            .shapes
            .iter()
            .filter(|shape| text_rect(&shape.shape, "Villa 00", true).is_some())
            .count(),
        2
    );
    let mut hidden_pets = snapshot.clone();
    Arc::make_mut(&mut hidden_pets.villages)
        .iter_mut()
        .find(|village| village.account.capture.tag() == &tag)
        .expect("hidden pets fixture")
        .account
        .metadata
        .hide_pets = true;
    let hidden_output = radar_frame(&hidden_pets);
    let pet_column = locate(&hidden_output, "Mascotas", true).expect("pet column");
    let account_row = hidden_output
        .shapes
        .iter()
        .filter_map(|shape| text_rect(&shape.shape, "Villa 00", true))
        .find(|rect| rect.top() > pet_column.bottom())
        .expect("account row below the table header");
    let pet_cell_contains = |value| {
        hidden_output.shapes.iter().any(|shape| {
            text_rect(&shape.shape, value, true).is_some_and(|rect| {
                (rect.center().x - pet_column.center().x).abs() < 35.0
                    && (rect.center().y - account_row.center().y).abs() < 10.0
            })
        })
    };
    assert!(pet_cell_contains("—"));
    assert!(!pet_cell_contains("0/1"));
    assert!(!pet_cell_contains("1/1"));
    let mut renewed = snapshot.clone();
    Arc::make_mut(&mut renewed.villages)
        .iter_mut()
        .find(|village| village.account.capture.tag() == &tag)
        .expect("radar fixture")
        .trackers
        .insert(
            Tracker::Clock,
            cokencio_domain::UnixMillis(snapshot.now.0 + 1000),
        );
    let radar_output = radar_frame(&renewed);
    let clock = locate(&radar_output, "Reloj", true).expect("restarted timer is upcoming");
    assert!(
        clock.top()
            > locate(&radar_output, "Próximo en terminar", true)
                .expect("table header")
                .bottom()
    );
    assert_eq!(
        radar_output
            .shapes
            .iter()
            .filter(|shape| text_rect(&shape.shape, "Reloj", true).is_some())
            .count(),
        1
    );
    app.radar_kind = board::RadarKind::All;
    let mut calendar = snapshot.clone();
    calendar.now = cokencio_domain::UnixMillis(
        chrono::DateTime::parse_from_rfc3339("2026-12-03T19:00:00Z")
            .expect("event fixture")
            .timestamp_millis(),
    );
    calendar.config.extra.insert(
        board::REWARDS_DEADLINE_KEY.into(),
        (calendar.now.0 + 56 * 60 * 60 * 1_000).into(),
    );
    let medal_at = cokencio_domain::UnixMillis(calendar.now.0 + 1_000);
    Arc::make_mut(&mut calendar.villages)[0]
        .account
        .metadata
        .medal_shop_at = Some(medal_at);
    let calendar_ctx = Context::default();
    let events = calendar_ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(640.0, 780.0),
            )),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| board::accounts(&mut app, ui, &calendar));
        },
    );
    for (label, time) in [
        ("Juegos del Clan · Recompensas", "02d 08h"),
        ("Capital", "12h 00m"),
    ] {
        let label = locate(&events, label, true).expect("activity label");
        let time = locate(&events, time, true).expect("activity clock");
        assert!((label.center().y - time.center().y).abs() < 3.0);
        assert!(label.right() < time.left());
    }
    assert!(locate(&events, "Actividades", true).is_some());
    assert!(locate(&events, "Reclamar en", false).is_none());
    assert!(locate(&events, "Juegos del Clan · Puntos", true).is_none());
    assert!(locate(&events, "Pócima de investigación", true).is_some());
    assert!(locate(&events, "Pócima de mascotas", true).is_some());
    assert!(locate(&events, runtime::MEDAL_SHOP_ACTIVITY, true).is_none());
    Arc::make_mut(&mut calendar.villages)[0]
        .account
        .metadata
        .medal_shop_at = Some(calendar.now);
    let due = calendar_ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(640.0, 780.0),
            )),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| board::accounts(&mut app, ui, &calendar));
        },
    );
    assert!(locate(&due, runtime::MEDAL_SHOP_ACTIVITY, true).is_some());
    Arc::make_mut(&mut calendar.villages)[0]
        .account
        .metadata
        .medal_shop_at = None;
    let utc = |text| {
        cokencio_domain::UnixMillis(
            chrono::DateTime::parse_from_rfc3339(text)
                .expect("cycle fixture")
                .timestamp_millis(),
        )
    };
    for village in Arc::make_mut(&mut calendar.villages) {
        let marks = &mut village.account.metadata.events;
        marks.trader_lab_week = Some(utc("2026-12-01T08:00:00Z"));
        marks.trader_pets_week = Some(utc("2026-12-01T08:00:00Z"));
        marks.cg_claimed = true;
        marks.rewards_cycle = Some(utc("2026-11-22T08:00:00Z"));
        marks.raid_done = true;
        marks.raid_cycle = Some(utc("2026-12-04T07:00:00Z"));
    }
    let marked = calendar_ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(640.0, 780.0),
            )),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| board::accounts(&mut app, ui, &calendar));
        },
    );
    assert!(locate(&marked, "Actividades", true).is_none());
    let frames: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Rect(rect) if rect.fill == PANEL => Some(rect.rect),
            _ => None,
        })
        .collect();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].top(), frames[1].top());
    assert_eq!(frames[0].bottom(), frames[1].bottom());
    assert!(locate(&output, "Libre ×6", true).is_some());
    assert!(locate(&output, "Libre", true).is_some());
    let positions: Vec<_> = (9001..=9006)
        .map(|id| {
            let label = if id == 9002 {
                long_name.into()
            } else {
                id.to_string()
            };
            locate(&output, &label, true)
                .expect("visible builder")
                .center()
                .y
        })
        .collect();
    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
    let sections = [
        "Constructores",
        "Laboratorio",
        "Mascotas",
        "Ayudantes",
        "Aldea nocturna",
    ]
    .map(|label| locate(&output, label, true).expect("activity block").top());
    assert!(sections.windows(2).all(|pair| pair[0] < pair[1]));
    for (label, block) in [
        ("9010", 1),
        ("9011", 2),
        ("Ayudante de construcción", 3),
        ("9012", 4),
    ] {
        let row = locate(&output, label, true).expect("activity row").top();
        assert!(row > sections[block]);
        if let Some(&next_block) = sections.get(block + 1) {
            assert!(row < next_block);
        }
    }
    for initial in ["A", "P", "C"] {
        let badge = locate(&output, initial, true).expect("builder acceleration badge");
        assert!((badge.center().y - positions[0]).abs() < 3.0);
    }
    assert!(!output.shapes.iter().any(|item| {
        matches!(&item.shape, Shape::Circle(circle) if (circle.center.y - positions[0]).abs() < 3.0)
    }));
    let lab = locate(&output, "9010", true).expect("lab upgrade");
    assert!(output.shapes.iter().any(|item| {
        text_rect(&item.shape, "P", true)
            .is_some_and(|rect| (rect.center().y - lab.center().y).abs() < 3.0)
    }));
    let countdown = locate(&output, &lab_boost_time, true).expect("visible potion countdown");
    assert!((countdown.center().y - lab.center().y).abs() < 3.0);
    assert!(!output.shapes.iter().any(|item| {
        text_rect(&item.shape, "Pócima de investigación", false).is_some_and(|rect| {
            rect.top() > sections[1]
                && rect.top() < sections[2]
                && rect.center().x < frames[0].right()
        })
    }));
    assert!(locate(&output, "T", true).is_none());
    let night_builders = locate(&output, "9012", true).expect("night builder");
    let star_lab = locate(&output, "9013", true).expect("star lab");
    assert!(night_builders.bottom() < star_lab.top());
    for occupied in ["Const 0/6", "Lab 0", "Masc 0"] {
        assert!(locate(&output, occupied, true).is_none());
    }
    assert!(locate(&output, "Ayud 1", true).is_some());
    assert!(locate(&output, "Reposo", false).is_none());
    assert!(locate(&output, &resting, true).is_some());
    let [short, long] = clocks.map(|clock| locate(&output, &clock, true).expect("builder clock"));
    assert!((short.right() - long.right()).abs() < 1.0);
    let tracker_labels =
        ["Forja", "Bonus", "Reloj"].map(|name| locate(&output, name, true).expect("tracker label"));
    for pair in tracker_labels.windows(2) {
        assert!(pair[0].right() < pair[1].left());
        assert!((pair[0].top() - pair[1].top()).abs() < 1.0);
    }
    for (label, time) in [
        ("Forja", "01h 01m"),
        ("Bonus", "02h 02m"),
        ("Reloj", "Libre"),
    ] {
        let label = locate(&output, label, true).expect("clock label");
        let time = locate(&output, time, true).expect("full clock value");
        assert!(label.bottom() <= time.top());
        assert!((label.center().x - time.center().x).abs() < 3.0);
    }

    click(&mut app, &ctx, "Libre");
    assert!(matches!(app.timer_edit, Some((ref account, Tracker::Forge, _)) if account == &tag));
    frame(&mut app, &ctx, vec![Event::Text("0130".into())]);
    frame(
        &mut app,
        &ctx,
        vec![Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
    assert!(app.timer_edit.is_none());
    let output = frame(&mut app, &ctx, Vec::new());
    let timer_position = |output: &FullOutput, label: &str| {
        let row = locate(output, label, true).expect("timer label");
        output
            .shapes
            .iter()
            .filter_map(|shape| text_rect(&shape.shape, "Libre", true))
            .find(|rect| {
                rect.top() >= row.bottom() && (rect.center().x - row.center().x).abs() < 3.0
            })
            .expect("timer button")
            .center()
    };
    let pos = timer_position(&output, "Bonus");
    for pressed in [true, false] {
        frame(
            &mut app,
            &ctx,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::ALT,
                },
            ],
        );
    }
    let output = frame(&mut app, &ctx, Vec::new());
    let pos = timer_position(&output, "Reloj");
    let time = ctx.input(|input| input.time) + 0.02;
    let pointer = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame_at(
        &mut app,
        &ctx,
        vec![Event::PointerMoved(pos), pointer(true)],
        Some(time),
    );
    frame_at(&mut app, &ctx, Vec::new(), Some(time + 0.70));
    frame_at(&mut app, &ctx, vec![pointer(false)], Some(time + 0.72));
    assert!(app.timer_edit.is_none());
    let start = Instant::now();
    loop {
        let current = app.channel.snapshots.borrow().clone().expect("snapshot");
        let timers = &current
            .villages
            .iter()
            .find(|item| item.account.capture.tag() == &tag)
            .expect("account")
            .trackers;
        if let (Some(forge), Some(star), Some(clock)) = (
            timers.get(&Tracker::Forge),
            timers.get(&Tracker::Star),
            timers.get(&Tracker::Clock),
        ) {
            assert!((5_395_000..=5_400_000).contains(&(forge.0 - current.now.0)));
            assert!((82_795_000..=82_800_000).contains(&(star.0 - current.now.0)));
            assert!((82_795_000..=82_800_000).contains(&(clock.0 - current.now.0)));
            assert!(!current
                .alert_history
                .iter()
                .any(|entry| entry.target.account == tag));
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "inline and shortcut timers"
        );
        thread::sleep(Duration::from_millis(5));
    }

    assert!(app.send(Command::Edit(
        tag.clone(),
        cokencio_domain::Edit::HideBB(true)
    )));
    let start = Instant::now();
    loop {
        let current = app.channel.snapshots.borrow().clone().expect("snapshot");
        let hidden = current.villages.iter().any(|village| {
            village.account.capture.tag() == &tag && village.account.metadata.hide_bb
        });
        if hidden {
            assert!(!current.alerts.iter().any(|alert| {
                alert.target.account == tag
                    && alert.target.source == cokencio_domain::AlertSource::NightUpgrade
            }));
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "hide nocturnal village"
        );
        thread::sleep(Duration::from_millis(5));
    }
    let old_capture = serde_json::json!({
        "tag": "A01", "name": "Villa 01", "timestamp": timestamp - 3600,
        "buildings": [{"data": 999991, "lvl": 1, "timer": 1800}]
    });
    assert!(app.send(Command::ImportText(old_capture.to_string())));
    let output = wait_text(&mut app, &ctx, "Terminó: 999991");
    assert!(locate(&output, "30m", false).is_some());
    let next_capture = serde_json::json!({
        "tag": "A01", "name": "Villa 01", "timestamp": timestamp,
        "buildings": [{"data": 999992, "lvl": 1, "timer": 1800}]
    });
    assert!(app.send(Command::ImportText(next_capture.to_string())));
    let output = wait_text(&mut app, &ctx, "999992");
    assert!(locate(&output, "Terminó: 999991", true).is_none());
    app.go(Page::Settings);
    click(&mut app, &ctx, "Colores");
    wait_text(&mut app, &ctx, "Preaviso visual (min)");
    let mut config = snapshot.config.clone();
    config.extra.insert(TEXT_SIZE_KEY.into(), 120.into());
    config
        .extra
        .insert(board::CARD_WIDTH_KEY.into(), 380.into());
    config
        .extra
        .insert(board::VISUAL_WARNING_KEY.into(), 45.into());
    config
        .extra
        .insert(runtime::CARD_FREE_COLOR_KEY.into(), "#FF0000".into());
    config
        .extra
        .insert(runtime::CARD_BUILDERS_COLOR_KEY.into(), "#FF0000".into());
    config
        .extra
        .insert(runtime::CARD_UPGRADE_COLOR_KEY.into(), "#00FF00".into());
    assert!(app.send(Command::SaveConfig(Box::new(config))));
    let start = Instant::now();
    while (ctx.zoom_factor() - 1.2).abs() > f32::EPSILON {
        frame(&mut app, &ctx, Vec::new());
        assert!(start.elapsed() < Duration::from_secs(5), "text scale");
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        text_size_percent(&files.load_config().expect("saved config")),
        120
    );
    assert_eq!(
        board::card_width(&files.load_config().expect("saved config")),
        380
    );
    let config = files.load_config().expect("saved config");
    assert_eq!(board::visual_warning_minutes(&config), 45);
    assert_eq!(board::free_color(&config), Color32::RED);
    assert_eq!(
        board::text_color(&config, runtime::CARD_BUILDERS_COLOR_KEY),
        Color32::RED
    );
    assert_eq!(
        board::text_color(&config, runtime::CARD_UPGRADE_COLOR_KEY),
        Color32::GREEN
    );
}

#[test]
fn history_recovers_expired_timers_and_removes_reused_slots() {
    use cokencio_domain::{AlertHistoryEntry, AlertSource, AlertTarget, Capture, Edit, UnixMillis};

    let profile = tempdir().expect("temporary profile");
    let defaults = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../defaults");
    let files = ExternalFiles::initialize(profile.path(), &defaults).expect("templates");
    let mut config = files.load_config().expect("config");
    config.auto_listen = false;
    config.mute_all = true;
    files.save_config(&config).expect("silent mode");
    let rules = files.load_rules().expect("rules");
    let catalog = files.load_catalog().expect("catalog");
    let db_path = profile.path().join("cokencio.sqlite");
    let mut db = Database::open(&db_path).expect("database");
    let now = cokencio_storage::utc_now().expect("clock");
    let expired = UnixMillis(now.0 - 60_000);
    let next = UnixMillis(now.0 + 60_000);
    let first = Tag::new("A00").expect("first tag");
    let second = Tag::new("A01").expect("second tag");

    let old_capture: Capture = serde_json::from_value(serde_json::json!({
        "tag": first, "timestamp": (now.0 - 120_000) / 1000,
        "units": [{"data": 4000000, "lvl": 1, "timer": 60}],
        "buildings2": [{"data": 1000015, "lvl": 1, "timer": 60}]
    }))
    .expect("old capture");
    let upgrades = old_capture.upgrades(&rules).expect("old upgrades");
    let old_upgrade = |group| {
        upgrades
            .iter()
            .find(|upgrade| upgrade.id.group == group)
            .expect("old upgrade")
    };
    let upgrade = old_upgrade("lab");
    let night_upgrade = old_upgrade("nightBuilders");
    let capture: Capture = serde_json::from_value(serde_json::json!({
        "tag": first, "timestamp": now.0 / 1000,
        "units": [{"data": 4000001, "lvl": 1, "timer": 3600}],
        "buildings2": [{"data": 1000016, "lvl": 1, "timer": 3600}],
        "helpers": [{"data": 93000001, "lvl": 2, "helper_timer": 1800}]
    }))
    .expect("capture with occupied lab and helper");
    db.import_capture(capture, &rules, &catalog, now)
        .expect("save first account");
    let capture: Capture = serde_json::from_value(serde_json::json!({
        "tag": second, "timestamp": (now.0 - 120_000) / 1000,
        "buildings2": [{"data": 1000015, "lvl": 1, "timer": 60},
                      {"data": 1000016, "lvl": 1, "timer": 3600}]
    }))
    .expect("second capture");
    db.import_capture(capture, &rules, &catalog, now)
        .expect("save second account");
    db.append_alert_history(vec![AlertHistoryEntry {
        at: night_upgrade.finish,
        target: AlertTarget {
            account: second.clone(),
            element: serde_json::to_string(&night_upgrade.id).expect("night upgrade identity"),
            source: AlertSource::NightUpgrade,
            due: night_upgrade.finish,
        },
        count: Some(1),
        warning_minutes: None,
    }])
    .expect("save current night alert");
    for (tag, tracker) in [
        (&first, Tracker::Forge),
        (&first, Tracker::Star),
        (&first, Tracker::Clock),
        (&second, Tracker::Forge),
    ] {
        db.edit(tag, Edit::Tracker(tracker, Some(expired)), now, &rules)
            .expect("save expired timer");
    }
    let stale = [
        (
            AlertSource::MainUpgrade,
            serde_json::to_string(&upgrade.id).expect("upgrade identity"),
            upgrade.finish,
            None,
        ),
        (
            AlertSource::MainUpgrade,
            serde_json::to_string(&upgrade.id).expect("upgrade identity"),
            upgrade.finish,
            Some(30),
        ),
        (
            AlertSource::NightUpgrade,
            serde_json::to_string(&night_upgrade.id).expect("night upgrade identity"),
            night_upgrade.finish,
            None,
        ),
        (AlertSource::Helper, "93000001".into(), expired, None),
    ]
    .into_iter()
    .map(
        |(source, element, due, warning_minutes)| AlertHistoryEntry {
            at: expired,
            target: AlertTarget {
                account: first.clone(),
                source,
                element,
                due,
            },
            count: None,
            warning_minutes,
        },
    )
    .collect();
    db.append_alert_history(stale).expect("save stale alerts");

    let channel = runtime::start(
        Paths {
            data: profile.path().into(),
            defaults,
        },
        Arc::new(ClipboardUnavailable),
        Platform::Desktop,
        || {},
    )
    .expect("worker");
    let wait_for = |expected| {
        let start = Instant::now();
        loop {
            if let Some(snapshot) = channel.snapshots.borrow().as_ref() {
                if snapshot.visible_alert_history().count() == expected {
                    return snapshot.clone();
                }
            }
            assert!(start.elapsed() < Duration::from_secs(5), "alert history");
            thread::sleep(Duration::from_millis(5));
        }
    };
    let snapshot = wait_for(5);
    for (tag, source) in [
        (&first, AlertSource::Forge),
        (&first, AlertSource::Star),
        (&first, AlertSource::Clock),
        (&second, AlertSource::Forge),
    ] {
        assert!(snapshot.visible_alert_history().any(|entry| {
            &entry.target.account == tag && entry.target.source == source && entry.at == expired
        }));
    }
    channel
        .commands
        .try_send(Command::Edit(second.clone(), Edit::HideBB(true)))
        .expect("hide second account night alerts");
    let snapshot = wait_for(4);
    assert!(snapshot.alerts.iter().any(|alert| {
        alert.target.account == first && alert.target.source == AlertSource::NightUpgrade
    }));
    assert!(!snapshot.alerts.iter().any(|alert| {
        alert.target.account == second && alert.target.source == AlertSource::NightUpgrade
    }));
    assert_eq!(
        db.alert_history().expect("hidden history retained").len(),
        5
    );
    channel
        .commands
        .try_send(Command::Edit(second.clone(), Edit::HideBB(false)))
        .expect("show second account night alerts");
    let snapshot = wait_for(5);
    assert!(snapshot.visible_alert_history().any(|entry| {
        entry.target.account == second && entry.target.source == AlertSource::NightUpgrade
    }));
    for tracker in [Tracker::Forge, Tracker::Star, Tracker::Clock] {
        channel
            .commands
            .try_send(Command::Edit(
                first.clone(),
                Edit::Tracker(tracker, Some(next)),
            ))
            .expect("renew timer");
    }
    let snapshot = wait_for(2);
    let sources: std::collections::BTreeSet<_> = snapshot
        .visible_alert_history()
        .map(|entry| {
            assert_eq!(entry.target.account, second);
            entry.target.source
        })
        .collect();
    assert_eq!(
        sources,
        [AlertSource::Forge, AlertSource::NightUpgrade].into()
    );
    assert_eq!(db.alert_history().expect("persisted history").len(), 2);
}

#[test]
fn isolated_alert_lab_runs_two_fifty_account_waves() {
    let profile = tempdir().expect("temporary live profile");
    let defaults = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../defaults");
    let files = ExternalFiles::initialize(profile.path(), &defaults).expect("templates");
    let mut config = files.load_config().expect("config");
    config.auto_listen = false;
    files.save_config(&config).expect("manual mode");
    let database = profile.path().join("cokencio.sqlite");
    let mut db = Database::open(&database).expect("live database");
    let rules = files.load_rules().expect("rules");
    let catalog = files.load_catalog().expect("catalog");
    let now = cokencio_storage::utc_now().expect("clock");
    let captured = (now.0 - 120_000) / 1000;
    let capture = serde_json::from_value(serde_json::json!({
        "tag": "REAL01", "name": "Real", "timestamp": captured,
        "helpers": [{"data": 93000002, "lvl": 2}, {"data": 93000001, "lvl": 2, "helper_cooldown": 60}]
    })).expect("capture");
    let account = db
        .import_capture(capture, &rules, &catalog, now)
        .expect("save real account");
    let tag = account.capture.tag();
    db.edit(tag, cokencio_domain::Edit::MuteAlerts(true), now, &rules)
        .expect("mute real account");
    let account = db
        .edit(
            tag,
            cokencio_domain::Edit::Tracker(
                Tracker::Star,
                Some(cokencio_domain::UnixMillis(now.0 - 60_000)),
            ),
            now,
            &rules,
        )
        .expect("save real bonus");
    let mut live = runtime::start(
        Paths {
            data: profile.path().into(),
            defaults,
        },
        Arc::new(ClipboardUnavailable),
        Platform::Desktop,
        || {},
    )
    .expect("live worker");

    live.commands.try_send(Command::OpenLab).expect("open lab");
    let start = Instant::now();
    let lab = loop {
        match live.notices.try_recv() {
            Ok(Notice::LabOpened(channel)) => break channel,
            Ok(Notice::Error(error)) => panic!("{error}"),
            _ => {}
        }
        assert!(start.elapsed() < Duration::from_secs(5), "start alert lab");
        thread::sleep(Duration::from_millis(10));
    };
    lab.commands
        .try_send(Command::RunScenario(crate::scenario::Options {
            rounds: 2,
            seconds: 8,
            audio: false,
            ..Default::default()
        }))
        .expect("run test waves");
    let start = Instant::now();
    loop {
        if let Some(snapshot) = lab.snapshots.borrow().as_ref() {
            if let Some(report) = snapshot
                .lab
                .as_ref()
                .filter(|report| report.round == 2 && !report.active)
            {
                assert_eq!(snapshot.villages.len(), 50);
                assert_eq!(report.expected, 850);
                assert_eq!(report.received, report.expected, "{:?}", report.examples);
                assert_eq!(report.total_missing, 0, "{:?}", report.examples);
                assert!(report.history_batch >= 100);
                assert_eq!(report.sound_batch, 0);
                break;
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(26),
            "complete both stress rounds"
        );
        thread::sleep(Duration::from_millis(20));
    }
    drop(lab);
    live.commands
        .try_send(Command::ResumeLiveAudio)
        .expect("return to live mode");
    assert_eq!(
        db.accounts().expect("live accounts"),
        std::slice::from_ref(&account)
    );
    let history = db.alert_history().expect("live history");
    assert_eq!(history.len(), 2);
    assert!(history
        .iter()
        .all(|entry| entry.target.account == *account.capture.tag()));
    use cokencio_domain::AlertSource;
    assert!(history
        .iter()
        .any(|entry| entry.target.source == AlertSource::Helper));
    assert!(history
        .iter()
        .any(|entry| entry.target.source == AlertSource::Star));
    let ctx = Context::default();
    let mut app = App::new(&ctx, live, false);
    wait_text(&mut app, &ctx, "Historial 2");
    click(&mut app, &ctx, "Historial 2");
    let output = wait_text(&mut app, &ctx, "Ayudantes libres sin hora registrada");
    assert!(locate(&output, "Alquimista", true).is_some());
    wait_text(&mut app, &ctx, "Bonus");
}
