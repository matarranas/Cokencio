use super::{
    board, cell, hex_color, text_size_percent, App, Dialog, FileKind, Page, AMBER, BORDER, GREEN,
    HIDDEN_TABS_KEY, INK, MUTED, PANEL, TABS, TEXT_SIZE_KEY, TEXT_SIZE_RANGE,
};
use crate::runtime::{
    Command, Snapshot, Village, CARD_FREE_COLOR_KEY, CARD_TEXT_COLORS, CARD_WORKING_COLOR_KEY,
    OAUTH_CLIENT_ID_KEY, OAUTH_SAVED_SECRET_KEY,
};
use chrono::{DateTime, Local, NaiveDateTime};
use cokencio_domain::{
    display_name, AlertSource, AlertTarget, Edit, GameId, InventoryCorrection, InventoryRow, Level,
    LevelCount, Maintenance, Tag, Tone, TransitionKind, UnixMillis, MEDAL_SHOP_WEEK_MINUTES,
};
use cokencio_storage::Config;
use eframe::egui::{self, Context, Frame, Key, Margin, RichText, Stroke, Ui, ViewportCommand};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    time::{Duration, Instant},
};

pub struct Preferences {
    config: Config,
    area: SettingsArea,
    original_palette: [String; 4],
    folder: String,
    warnings: String,
    rewards_deadline: String,
    oauth: String,
    redirect: String,
    callback: String,
    piper_executable: String,
    piper_model: String,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum SettingsArea {
    #[default]
    Interface,
    Notifications,
    Colors,
    Data,
}

impl Preferences {
    fn new(config: &Config) -> Self {
        Self {
            config: config.clone(),
            area: SettingsArea::default(),
            original_palette: palette(config),
            folder: config
                .import_folder
                .as_ref()
                .map_or_else(String::new, |path| path.display().to_string()),
            warnings: config
                .warning_minutes
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", "),
            rewards_deadline: config
                .extra
                .get(board::REWARDS_DEADLINE_KEY)
                .and_then(serde_json::Value::as_i64)
                .and_then(DateTime::from_timestamp_millis)
                .map(|at| {
                    at.with_timezone(&Local)
                        .format("%Y-%m-%d %H:%M")
                        .to_string()
                })
                .unwrap_or_default(),
            oauth: extra(config, OAUTH_CLIENT_ID_KEY),
            redirect: extra(config, "oauthRedirect"),
            callback: String::new(),
            piper_executable: config
                .piper_executable
                .as_ref()
                .map_or_else(String::new, |path| path.display().to_string()),
            piper_model: config
                .piper_model
                .as_ref()
                .map_or_else(String::new, |path| path.display().to_string()),
        }
    }
}

pub fn page(app: &mut App, ui: &mut Ui, s: &Snapshot) {
    match app.page {
        Page::Inventory => inventory(app, ui, s),
        Page::Catalog => catalog(app, ui, s),
        Page::Audit => audit(app, ui, s),
        Page::Settings => settings(app, ui, s),
        Page::Accounts | Page::Radar => {}
    }
}

pub fn dialog(app: &mut App, ctx: &Context, s: &Snapshot) {
    let Some(mut dialog) = app.dialog.take() else {
        return;
    };
    let title = match &dialog {
        Dialog::Capture { .. } => "Pegar JSON",
        Dialog::File { kind, .. } => file_kind(*kind),
        Dialog::Name { .. } => "Nombre del ID",
        Dialog::Account(..) => "Cuenta",
        Dialog::Task(_, _) => "Nueva tarea",
        Dialog::Inventory { manual: true, .. } => "Inventario manual",
        Dialog::Inventory { .. } => "Corregir niveles",
        Dialog::Maintenance { .. } => "Mantenimiento",
    };
    let mut open = true;
    let mut done = false;
    egui::Window::new(title)
        .id(egui::Id::new("operation"))
        .open(&mut open)
        .collapsible(false)
        .default_width(
            if matches!(dialog, Dialog::Account(..) | Dialog::Capture { .. }) {
                440.0
            } else {
                340.0
            },
        )
        .show(ctx, |ui| match &mut dialog {
            Dialog::Capture {
                text,
                focus,
                request,
                deadline,
            } => {
                let editor_id = ui.make_persistent_id("capture-editor");
                let pasted = (*focus || ui.memory(|memory| memory.has_focus(editor_id)))
                    .then(|| {
                        ui.input_mut(|input| {
                            let mut latest = None;
                            input.events.retain_mut(|event| {
                                if let egui::Event::Paste(value) = event {
                                    if !value.is_empty() {
                                        latest = Some(std::mem::take(value));
                                    }
                                    false
                                } else {
                                    true
                                }
                            });
                            latest
                        })
                    })
                    .flatten();
                if let Some(pasted) = pasted {
                    *text = pasted;
                    *deadline = None;
                }
                let editor = egui::ScrollArea::vertical()
                    .id_salt("capture-json")
                    .max_height((ctx.screen_rect().height() * 0.42).clamp(90.0, 280.0))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(text)
                                .id(editor_id)
                                .code_editor()
                                .desired_rows(6)
                                .desired_width(ui.available_width())
                                .hint_text("Ctrl+V"),
                        )
                    })
                    .inner;
                if std::mem::take(focus) {
                    editor.request_focus();
                }
                let fallback = ui.input(|i| {
                    i.events.iter().any(|event| {
                        matches!(event, egui::Event::Key {
                    key: Key::V, pressed: false, modifiers, ..
                } if modifiers.command)
                    })
                });
                if editor.has_focus() && fallback && text.is_empty() && deadline.is_none() {
                    app.send(Command::PasteClipboard);
                }
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Pegar del portapapeles").clicked() {
                        *deadline = None;
                        editor.request_focus();
                        app.send(Command::PasteClipboard);
                    }
                    if ui.button("Importar JSON").clicked() {
                        app.send(Command::ImportText(text.clone()));
                    }
                });
                if std::mem::take(request) {
                    editor.request_focus();
                    if app.mobile {
                        app.send(Command::PasteClipboard);
                    } else {
                        ctx.send_viewport_cmd(ViewportCommand::RequestPaste);
                        *deadline = Some(Instant::now() + Duration::from_millis(150));
                        ctx.request_repaint();
                    }
                }
                if let Some(at) = *deadline {
                    let delay = at.saturating_duration_since(Instant::now());
                    if delay.is_zero() {
                        *deadline = None;
                        app.send(Command::PasteClipboard);
                    } else {
                        ctx.request_repaint_after(delay);
                    }
                }
            }
            Dialog::File { path, kind } => {
                let response = input(ui, path, "Ruta del archivo JSON");
                if submit(
                    ui,
                    &response,
                    match kind {
                        FileKind::Export => "Guardar",
                        FileKind::Backup => "Restaurar",
                        FileKind::OAuth => "Cargar y conectar",
                        _ => "Importar",
                    },
                ) {
                    if path.trim().is_empty() {
                        app.notice("Falta la ruta del archivo.");
                    } else {
                        let path = PathBuf::from(path.trim());
                        done = app.send(match kind {
                            FileKind::Capture => Command::ImportCaptureFile(path),
                            FileKind::Legacy => Command::ImportLegacy(path),
                            FileKind::Backup => Command::ImportBackup(path),
                            FileKind::Catalog => Command::ImportCatalog(path),
                            FileKind::Export => Command::ExportBackup(path),
                            FileKind::OAuth => Command::ImportDriveClient(path),
                        });
                    }
                }
            }
            Dialog::Name { id, value } => {
                ui.monospace(id.0.to_string());
                let response = input(ui, value, "Nombre");
                if submit(ui, &response, "Guardar") {
                    done = app.send(Command::Catalog(*id, value.trim().to_owned()));
                }
            }
            Dialog::Account(tag, medal_time) => {
                if let Some(v) = s.villages.iter().find(|v| v.account.capture.tag() == tag) {
                    account(app, ui, s, v, medal_time);
                }
            }
            Dialog::Task(tag, task) => {
                let response = input(ui, task, "Tarea");
                if submit(ui, &response, "Añadir") && !task.trim().is_empty() {
                    done = app.send(Command::Edit(
                        tag.clone(),
                        Edit::AddTask(task.trim().into()),
                    ));
                }
            }
            Dialog::Inventory {
                tag,
                category,
                id,
                from,
                to,
                quantity,
                manual,
            } => {
                egui::ComboBox::from_id_salt("item-category")
                    .selected_text(inventory_heading(category).1)
                    .show_ui(ui, |ui| {
                        for (key, label) in INVENTORY_SECTIONS {
                            if s.rules.inventory_categories.contains(key) {
                                ui.selectable_value(category, key.into(), label);
                            }
                        }
                    });
                input(ui, id, "ID");
                if !*manual {
                    input(ui, from, "Nivel de origen");
                }
                input(ui, to, "Nivel");
                let response = input(ui, quantity, "Cantidad");
                if submit(ui, &response, "Guardar") {
                    let result: Result<Command, &str> = (|| {
                        let id = GameId(id.trim().parse().map_err(|_| "ID inválido.")?);
                        if !s.rules.inventory_item_allowed(category, id) {
                            return Err("El ID no pertenece al tipo de inventario seleccionado.");
                        }
                        let count = quantity.trim().parse().map_err(|_| "Cantidad inválida.")?;
                        let level = parse_level(to)?;
                        if *manual {
                            let v = s
                                .villages
                                .iter()
                                .find(|v| v.account.capture.tag() == tag)
                                .ok_or("Cuenta desconocida.")?;
                            let edited = manual_stock(
                                &v.account.metadata.building_inventory,
                                category,
                                id,
                                level,
                                count,
                            );
                            Ok(Command::Edit(tag.clone(), Edit::Inventory(edited)))
                        } else {
                            Ok(Command::Correct(
                                tag.clone(),
                                InventoryCorrection {
                                    category: category.clone(),
                                    id,
                                    from: parse_level(from)?,
                                    to: level,
                                    count,
                                },
                            ))
                        }
                    })();
                    match result {
                        Ok(command) => done = app.send(command),
                        Err(error) => app.notice(error),
                    }
                }
            }
            Dialog::Maintenance { start, end } => {
                input(ui, start, "Inicio · AAAA-MM-DD HH:MM");
                let response = input(ui, end, "Fin · AAAA-MM-DD HH:MM");
                if submit(ui, &response, "Añadir") {
                    match parse_time(start)
                        .zip(parse_time(end))
                        .and_then(|(start, end)| Maintenance::new(start, end).ok())
                    {
                        Some(interval) => done = app.send(Command::Maintenance(interval, true)),
                        None => app.notice("Intervalo inválido. Usa AAAA-MM-DD HH:MM o RFC 3339."),
                    }
                }
            }
        });
    if open && !done && app.dialog.is_none() {
        app.dialog = Some(dialog);
    }
}

fn input(ui: &mut Ui, value: &mut String, hint: &str) -> egui::Response {
    ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .desired_width(300.0),
    )
}

fn submit(ui: &mut Ui, input: &egui::Response, label: &str) -> bool {
    ui.button(label).clicked() || (input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)))
}

fn file_kind(kind: FileKind) -> &'static str {
    match kind {
        FileKind::Capture => "Importar captura JSON",
        FileKind::Legacy => "Migrar cuentas anteriores",
        FileKind::Backup => "Restaurar respaldo",
        FileKind::Catalog => "Importar diccionario",
        FileKind::Export => "Exportar respaldo",
        FileKind::OAuth => "Cargar cliente OAuth de escritorio",
    }
}

fn account(
    app: &mut App,
    ui: &mut Ui,
    s: &Snapshot,
    v: &Village,
    medal_time: &mut Option<[String; 3]>,
) {
    let tag = v.account.capture.tag();
    let metadata = &v.account.metadata;
    ui.horizontal(|ui| {
        ui.strong(v.account.display_name());
        if metadata.custom_name.is_empty() {
            ui.monospace(tag.as_str());
        }
    });
    ui.horizontal_wrapped(|ui| {
        let id = ui.make_persistent_id((tag.as_str(), "rename"));
        let mut value = ui
            .data_mut(|data| data.get_temp::<String>(id))
            .unwrap_or_else(|| metadata.custom_name.clone());
        let response = input(ui, &mut value, "Nombre de cuenta");
        if submit(ui, &response, "Renombrar") {
            app.send(Command::Edit(
                tag.clone(),
                Edit::Name(value.trim().to_owned()),
            ));
        }
        ui.data_mut(|data| data.insert_temp(id, value));
        let mut order: Vec<_> = s.villages.iter().collect();
        order.sort_by_key(|village| {
            (
                village.account.metadata.order,
                village.account.capture.tag(),
            )
        });
        for (label, old) in [("Subir", true), ("Bajar", false)] {
            let neighbor = order
                .iter()
                .position(|village| village.account.capture.tag() == tag)
                .and_then(|index| {
                    if old {
                        index.checked_sub(1).and_then(|index| order.get(index))
                    } else {
                        order.get(index + 1)
                    }
                });
            if ui
                .add_enabled(neighbor.is_some(), egui::Button::new(label))
                .clicked()
            {
                if let Some(neighbor) = neighbor {
                    app.send(Command::Reorder(
                        tag.clone(),
                        neighbor.account.capture.tag().clone(),
                    ));
                }
            }
        }
        for (label, mut flag, action) in [
            (
                "Silenciar sonido",
                metadata.mute_alerts,
                Edit::MuteAlerts as fn(bool) -> Edit,
            ),
            ("Ocultar mascotas", metadata.hide_pets, Edit::HidePets),
            ("Ocultar mejoras nocturnas", metadata.hide_bb, Edit::HideBB),
        ] {
            if ui.checkbox(&mut flag, label).changed() {
                app.send(Command::Edit(tag.clone(), action(flag)));
            }
        }
        if ui.button("Inventario").clicked() {
            app.selected = Some(tag.clone());
            app.go(Page::Inventory);
        }
    });
    ui.separator();
    medal_shop(app, ui, s, v, medal_time);
    board::clan_events(app, ui, s, v, true);
    egui::ScrollArea::vertical()
        .max_height(340.0)
        .show(ui, |ui| {
            if ui.button("+ Tarea").clicked() {
                app.dialog = Some(Dialog::Task(tag.clone(), String::new()));
            }
            for (index, task) in metadata.tasks.iter().enumerate() {
                ui.horizontal(|ui| {
                    if ui
                        .small_button("✓")
                        .on_hover_text("Completar tarea")
                        .clicked()
                    {
                        app.send(Command::Edit(tag.clone(), Edit::CompleteTask(index)));
                    }
                    ui.label(task);
                });
            }
            if !v.upgrades.is_empty() {
                ui.separator();
            }
            board::activity_blocks(app, ui, s, v);
        });
}

fn medal_time_fields(ms: u64) -> [String; 3] {
    let minutes = ms.div_ceil(60_000);
    [minutes / 1_440, (minutes / 60) % 24, minutes % 60].map(|value| format!("{value:02}"))
}

fn medal_time_minutes([days, hours, minutes]: [&str; 3]) -> Option<u32> {
    let days: u8 = days.parse().ok()?;
    let hours: u8 = hours.parse().ok()?;
    let minutes: u8 = minutes.parse().ok()?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    let total = (u32::from(days) * 24 + u32::from(hours)) * 60 + u32::from(minutes);
    (total <= MEDAL_SHOP_WEEK_MINUTES).then_some(total)
}

fn select_medal_digits(ui: &Ui, id: egui::Id, value: &str) {
    let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(value.chars().count()),
        )));
    state.store(ui.ctx(), id);
}

fn medal_shop(
    app: &mut App,
    ui: &mut Ui,
    s: &Snapshot,
    v: &Village,
    edit: &mut Option<[String; 3]>,
) {
    ui.strong("Tienda de medallas");
    let tag = v.account.capture.tag();
    let expiry = v.account.metadata.medal_shop_at;
    let input_id = ui.make_persistent_id(("medal-time", tag.as_str()));
    if let Some(time) = edit {
        let ids = [0, 1, 2].map(|index| input_id.with(index));
        if ui.memory(|memory| ids.iter().any(|&id| memory.has_focus(id))) {
            let pasted = ui.input_mut(|input| {
                let index = input.events.iter().rposition(
                    |event| matches!(event, egui::Event::Paste(text) if text.contains(':')),
                )?;
                if let egui::Event::Paste(text) = input.events.remove(index) {
                    Some(text)
                } else {
                    None
                }
            });
            if let Some(pasted) = pasted {
                let mut parts = pasted.trim().split(':');
                let segments = std::array::from_fn(|_| parts.next().unwrap_or(""));
                if let Some(minutes) =
                    medal_time_minutes(segments).filter(|_| parts.next().is_none())
                {
                    *time = medal_time_fields(u64::from(minutes) * 60_000);
                } else {
                    app.notice("Usa días:horas:minutos (máx. 07:00:00).");
                }
            }
        }
        let mut close = false;
        ui.horizontal_wrapped(|ui| {
            let focused = ui.memory(|memory| ids.iter().any(|&id| memory.has_focus(id)));
            let stroke = if focused {
                ui.visuals().selection.stroke.color
            } else {
                BORDER
            };
            let enter = Frame::new()
                .fill(ui.visuals().extreme_bg_color)
                .stroke(Stroke::new(1.0_f32, stroke))
                .corner_radius(4)
                .inner_margin(Margin::symmetric(5, 0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        let mut enter = false;
                        let mut advance = None;
                        for (index, (value, label)) in time
                            .iter_mut()
                            .zip(["Días", "Horas", "Minutos"])
                            .enumerate()
                        {
                            if index != 0 {
                                ui.monospace(":");
                            }
                            let field = egui::TextEdit::singleline(value)
                                .id(ids[index])
                                .font(egui::TextStyle::Monospace)
                                .frame(false)
                                .margin(Margin::ZERO)
                                .desired_width(18.0)
                                .min_size(egui::vec2(18.0, ui.spacing().interact_size.y))
                                .char_limit(2)
                                .horizontal_align(egui::Align::Center)
                                .show(ui);
                            if field.response.clicked() || field.response.gained_focus() {
                                select_medal_digits(ui, ids[index], value);
                            }
                            if field.response.changed() {
                                value.retain(|ch| ch.is_ascii_digit());
                                if value.len() == 2 && index + 1 < ids.len() {
                                    advance = Some(index + 1);
                                }
                            }
                            enter |= field.response.lost_focus()
                                && ui.input(|i| i.key_pressed(Key::Enter));
                            field.response.on_hover_text(label);
                        }
                        if let Some(next) = advance {
                            ui.memory_mut(|memory| memory.request_focus(ids[next]));
                            select_medal_digits(ui, ids[next], &time[next]);
                            ui.ctx().request_repaint();
                        }
                        enter
                    })
                    .inner
                })
                .inner;
            let minutes = medal_time_minutes(time.each_ref().map(String::as_str));
            let save = ui
                .add_enabled(minutes.is_some(), egui::Button::new("Guardar plazo"))
                .clicked()
                || enter;
            if let Some(minutes) = minutes.filter(|_| save) {
                close = app.send(Command::Edit(tag.clone(), Edit::MedalShop(Some(minutes))));
            }
            if ui.small_button("Cancelar edición").clicked() {
                close = true;
            }
            if minutes.is_none() {
                ui.colored_label(AMBER, "Usa días:horas:minutos (máx. 07:00:00)");
            }
        });
        if close {
            *edit = None;
        }
        return;
    }
    ui.horizontal_wrapped(|ui| {
        let remaining = expiry
            .filter(|&at| at > s.now)
            .map(|at| at.0.abs_diff(s.now.0));
        let label = match (expiry, remaining) {
            (_, Some(ms)) => {
                ui.monospace(medal_time_fields(ms).join(":"));
                "Reiniciar 7 días"
            }
            (Some(_), None) => {
                ui.label(crate::runtime::MEDAL_SHOP_ACTIVITY);
                "Comprado · otros 7 días"
            }
            (None, None) => "Iniciar plazo de 7 días",
        };
        if ui.button("Editar tiempo").clicked() {
            let value = medal_time_fields(remaining.unwrap_or(0));
            let days = input_id.with(0);
            ui.memory_mut(|memory| memory.request_focus(days));
            select_medal_digits(ui, days, &value[0]);
            *edit = Some(value);
        }
        if ui.button(label).clicked() {
            app.send(Command::Edit(
                tag.clone(),
                Edit::MedalShop(Some(MEDAL_SHOP_WEEK_MINUTES)),
            ));
        }
        if expiry.is_some() && ui.small_button("Cancelar recordatorio").clicked() {
            app.send(Command::Edit(tag.clone(), Edit::MedalShop(None)));
        }
    });
}

fn selected<'a>(app: &mut App, ui: &mut Ui, s: &'a Snapshot) -> Option<&'a Village> {
    let first = s.villages.first()?;
    let current = app
        .selected
        .as_ref()
        .and_then(|tag| s.villages.iter().find(|v| v.account.capture.tag() == tag))
        .unwrap_or(first);
    let mut tag = current.account.capture.tag().clone();
    egui::ComboBox::from_id_salt("account-choice")
        .selected_text(current.account.display_name())
        .show_ui(ui, |ui| {
            for village in s.villages.iter() {
                ui.selectable_value(
                    &mut tag,
                    village.account.capture.tag().clone(),
                    village.account.display_name(),
                );
            }
        });
    app.selected = Some(tag.clone());
    s.villages.iter().find(|v| v.account.capture.tag() == &tag)
}

const INVENTORY_SECTIONS: [(&str, &str); 8] = [
    ("buildings", "Edificios · Aldea principal"),
    ("buildings2", "Edificios · Aldea nocturna"),
    ("traps", "Trampas · Aldea principal"),
    ("traps2", "Trampas · Aldea nocturna"),
    ("heroes", "Héroes · Aldea principal"),
    ("heroes2", "Héroes · Aldea nocturna"),
    ("guardians", "Guardianes"),
    ("pets", "Mascotas"),
];

fn inventory_heading(category: &str) -> (usize, &str) {
    INVENTORY_SECTIONS
        .iter()
        .enumerate()
        .find_map(|(index, &(key, title))| (key == category).then_some((index, title)))
        .unwrap_or((INVENTORY_SECTIONS.len(), category))
}

fn inventory(app: &mut App, ui: &mut Ui, s: &Snapshot) {
    let mut village = None;
    panel(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            village = selected(app, ui, s);
            collection_search(ui, &mut app.search);
            if let Some(village) = village {
                if ui.button("Añadir inventario manual").clicked() {
                    app.dialog = Some(stock(
                        village.account.capture.tag(),
                        s.rules
                            .inventory_categories
                            .iter()
                            .next()
                            .cloned()
                            .unwrap_or_default(),
                        String::new(),
                        true,
                    ));
                }
            }
        });
    });
    let Some(village) = village else {
        ui.label("Sin cuentas");
        return;
    };
    let query = app.search.trim().to_lowercase();
    let mut groups = BTreeMap::<_, BTreeMap<_, Vec<_>>>::new();
    for (manual, rows) in [
        (false, &village.inventory),
        (true, &village.account.metadata.building_inventory),
    ] {
        for row in rows {
            if !s.rules.inventory_item_allowed(&row.category, row.id) {
                continue;
            }
            let name = display_name(&s.catalog, row.id);
            if collection_match(row.id, &name, &query) {
                let subgroup = if matches!(row.category.as_str(), "buildings" | "buildings2") {
                    s.rules.building_group(row.id)
                } else {
                    (0, "")
                };
                groups
                    .entry(inventory_heading(&row.category))
                    .or_default()
                    .entry(subgroup)
                    .or_default()
                    .push((name, manual, row));
            }
        }
    }

    ui.add_space(5.0);
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if groups.is_empty() {
                ui.label(if query.is_empty() {
                    "Sin inventario"
                } else {
                    "Sin coincidencias"
                });
            }
            for ((_, title), sections) in groups {
                panel(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    collection_heading(ui, title, None);
                    for ((_, section), mut entries) in sections {
                        entries.sort_by(|left, right| {
                            left.0
                                .cmp(&right.0)
                                .then_with(|| left.1.cmp(&right.1))
                                .then_with(|| left.2.id.cmp(&right.2.id))
                        });
                        if !section.is_empty() {
                            ui.label(RichText::new(section).color(MUTED).strong());
                        }
                        for (index, (_, manual, row)) in entries.into_iter().enumerate() {
                            if index > 0 {
                                ui.separator();
                            }
                            inventory_row(app, ui, s, village, manual, row);
                        }
                    }
                });
                ui.add_space(6.0);
            }
            let v = village;
            ui.collapsing("Historial de mejoras", |ui| {
                if ui.button("Limpiar historial").clicked() {
                    app.send(Command::Edit(
                        v.account.capture.tag().clone(),
                        Edit::ClearHistory,
                    ));
                }
                for (index, entry) in v.account.metadata.upgrade_history.iter().enumerate().rev() {
                    if !entry
                        .id
                        .path
                        .first()
                        .is_some_and(|&id| s.rules.inventory_item_allowed(&entry.id.category, id))
                    {
                        continue;
                    }
                    ui.horizontal_wrapped(|ui| {
                        let state = match entry.kind {
                            TransitionKind::Started => "Iniciada",
                            TransitionKind::Completed => "Completada",
                            TransitionKind::Uncertain => "Por confirmar",
                        };
                        ui.label(state);
                        if let Some(&id) = entry.id.path.last() {
                            board::name(app, ui, s, id);
                        }
                        ui.monospace(time_label(entry.observed_at));
                        if entry.kind == TransitionKind::Uncertain
                            && entry.manually_confirmed < entry.unmatched_previous
                            && ui.button("Confirmar").clicked()
                        {
                            app.send(Command::Edit(
                                v.account.capture.tag().clone(),
                                Edit::Resolve { index, quantity: 1 },
                            ));
                        }
                    });
                }
            });
        });
}

fn inventory_row(
    app: &mut App,
    ui: &mut Ui,
    s: &Snapshot,
    village: &Village,
    manual: bool,
    row: &InventoryRow,
) {
    ui.push_id((row.id.0, manual), |ui| {
        ui.horizontal_top(|ui| {
            let width = ui.available_width();
            let action_width = 73.0;
            let body_width = (width - action_width - ui.spacing().item_spacing.x).max(1.0);
            ui.allocate_ui_with_layout(
                egui::vec2(body_width, 25.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_min_width(body_width);
                    ui.horizontal(|ui| {
                        let name_width =
                            (ui.available_width() - if manual { 104.0 } else { 53.0 }).max(1.0);
                        ui.allocate_ui_with_layout(
                            egui::vec2(name_width, 20.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.set_min_width(name_width);
                                board::name(app, ui, s, row.id);
                            },
                        );
                        ui.monospace(
                            RichText::new(format!("×{}", row.total().unwrap_or_default()))
                                .color(INK),
                        );
                        if manual {
                            ui.label(RichText::new("Manual").small().color(MUTED));
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        for level in &row.levels {
                            let label = level.level.map_or_else(
                                || "Sin nivel".into(),
                                |value| format!("Nv. {}", value.0),
                            );
                            Frame::new()
                                .fill(GREEN.gamma_multiply(0.12))
                                .corner_radius(3)
                                .inner_margin(Margin::symmetric(5, 2))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(format!("{label} ×{}", level.count))
                                            .monospace()
                                            .small()
                                            .color(GREEN),
                                    );
                                });
                        }
                    });
                },
            );
            if ui
                .add_sized(
                    [action_width, 23.0],
                    egui::Button::new(if manual { "Editar" } else { "Corregir" }),
                )
                .clicked()
            {
                app.dialog = Some(stock(
                    village.account.capture.tag(),
                    row.category.clone(),
                    row.id.0.to_string(),
                    manual,
                ));
            }
        });
    });
}

fn stock(tag: &Tag, category: String, id: String, manual: bool) -> Dialog {
    Dialog::Inventory {
        tag: tag.clone(),
        category,
        id,
        from: String::new(),
        to: String::new(),
        quantity: String::new(),
        manual,
    }
}

fn parse_level(text: &str) -> Result<Option<Level>, &'static str> {
    if text.trim().is_empty() {
        Ok(None)
    } else {
        text.trim()
            .parse()
            .map(Level)
            .map(Some)
            .map_err(|_| "Nivel inválido.")
    }
}

fn manual_stock(
    list: &[InventoryRow],
    category: &str,
    id: GameId,
    level: Option<Level>,
    count: u64,
) -> Vec<InventoryRow> {
    let mut list = list.to_vec();
    if !list.iter().any(|r| r.category == category && r.id == id) {
        list.push(InventoryRow {
            category: category.into(),
            id,
            levels: Vec::new(),
        });
    }
    if let Some(row) = list
        .iter_mut()
        .find(|r| r.category == category && r.id == id)
    {
        row.levels.retain(|old| old.level != level);
        if count > 0 {
            row.levels.push(LevelCount { level, count });
        }
        row.levels.sort_by_key(|item| item.level);
    }
    list.retain(|row| !row.levels.is_empty());
    list
}

fn collection_search(ui: &mut Ui, query: &mut String) {
    ui.add(
        egui::TextEdit::singleline(query)
            .hint_text("Buscar nombre o ID")
            .desired_width(160.0),
    );
}

fn collection_match(id: GameId, name: &str, query: &str) -> bool {
    query.is_empty() || id.0.to_string().contains(query) || name.to_lowercase().contains(query)
}

fn collection_heading(ui: &mut Ui, label: &str, count: Option<usize>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).strong().color(INK));
        if let Some(count) = count {
            ui.label(RichText::new(count.to_string()).monospace().color(MUTED));
        }
    });
}

fn catalog_group(s: &Snapshot, id: GameId) -> &str {
    s.rules
        .catalog_groups
        .get(&(id.0 / 1_000_000))
        .map_or("Otros", String::as_str)
}

fn catalog(app: &mut App, ui: &mut Ui, s: &Snapshot) {
    let visible_items = s
        .catalog
        .iter()
        .filter(|(&id, _)| s.rules.catalog_item_visible(id));
    let types: BTreeSet<_> = visible_items
        .clone()
        .map(|(&id, _)| catalog_group(s, id))
        .collect();
    if app
        .catalog_group
        .as_deref()
        .is_some_and(|kind| !types.contains(kind))
    {
        app.catalog_group = None;
    }
    panel(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            collection_search(ui, &mut app.search);
            egui::ComboBox::from_id_salt("catalog-type")
                .selected_text(app.catalog_group.as_deref().unwrap_or("Todos los tipos"))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut app.catalog_group, None, "Todos los tipos");
                    for kind in types {
                        ui.selectable_value(&mut app.catalog_group, Some(kind.into()), kind);
                    }
                });
            if ui.button("Nombrar ID").clicked() {
                match app.search.trim().parse() {
                    Ok(id) if s.rules.catalog_item_visible(GameId(id)) => {
                        app.dialog = Some(Dialog::Name {
                            id: GameId(id),
                            value: String::new(),
                        })
                    }
                    Ok(_) => app.notice("Ese tipo de elemento está oculto en el Catálogo."),
                    Err(_) => app.notice("Escribe un ID numérico en la búsqueda."),
                }
            }
        });
    });

    let query = app.search.trim().to_lowercase();
    let mut locations = BTreeMap::<GameId, (bool, bool)>::new();
    for village in s.villages.iter() {
        let capture = village.account.capture.raw_fields();
        let categories = s.rules.groups.values().flat_map(|group| {
            group
                .categories
                .iter()
                .map(|category| (category.as_str(), group.night_village))
        });
        for (category, night) in categories.chain([("guardians", false), ("equipment", false)]) {
            let Some(rows) = capture.get(category).and_then(serde_json::Value::as_array) else {
                continue;
            };
            for id in rows
                .iter()
                .filter_map(|row| row.get("data").and_then(serde_json::Value::as_u64))
            {
                let location = locations.entry(GameId(id)).or_default();
                if night {
                    location.1 = true;
                } else {
                    location.0 = true;
                }
            }
        }
    }
    let building_kind = catalog_group(s, s.rules.town_hall);
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for (&id, name) in visible_items {
        let kind = catalog_group(s, id);
        if app
            .catalog_group
            .as_deref()
            .is_none_or(|selected| selected == kind)
            && collection_match(id, name, &query)
        {
            let building = kind == building_kind && building_kind != "Otros";
            let location = match locations.get(&id) {
                Some((true, true)) => (2, "Ambas aldeas"),
                Some((true, false)) => (0, "Aldea principal"),
                Some((false, true)) => (1, "Aldea nocturna"),
                _ if s.rules.catalog_night_ids.contains(&id) => (1, "Aldea nocturna"),
                _ if s
                    .rules
                    .catalog_primary_families
                    .contains(&(id.0 / 1_000_000)) =>
                {
                    (0, "Aldea principal")
                }
                _ => (3, "Sin aldea registrada"),
            };
            let purpose = if building {
                s.rules.building_group(id)
            } else {
                (0, "")
            };
            groups
                .entry((kind, location, purpose))
                .or_default()
                .push((id, name.as_str()));
        }
    }
    if groups.is_empty() {
        ui.label("Sin coincidencias");
        return;
    }

    enum Line<'a> {
        Village(&'a str),
        Family(&'a str),
        Group(&'a str, usize),
        Entry(GameId, &'a str),
    }
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_by_key(|((kind, (location, _), (purpose, _)), _)| {
        let family = s
            .rules
            .catalog_groups
            .iter()
            .find_map(|(&family, label)| (label == kind).then_some(family))
            .unwrap_or(u64::MAX);
        (*location, family, *kind, *purpose)
    });
    let mut lines = Vec::new();
    let mut previous_village = "";
    let mut previous_kind = "";
    for ((kind, (_, location), (_, purpose)), mut entries) in groups {
        if location != previous_village {
            lines.push(Line::Village(location));
            previous_village = location;
            previous_kind = "";
        }
        if kind != previous_kind {
            lines.push(Line::Family(kind));
            previous_kind = kind;
        }
        if !purpose.is_empty() {
            lines.push(Line::Group(purpose, entries.len()));
        }
        entries.sort_by(|(left_id, left), (right_id, right)| {
            left.cmp(right).then_with(|| left_id.cmp(right_id))
        });
        lines.extend(entries.into_iter().map(|(id, name)| Line::Entry(id, name)));
    }

    ui.add_space(5.0);
    let height = ui.spacing().interact_size.y.max(26.0);
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(ui, height, lines.len(), |ui, range| {
            for index in range {
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), height),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_min_width(ui.available_width());
                        let rect = ui.max_rect();
                        let background = match &lines[index] {
                            Line::Village("Aldea principal") => egui::Color32::from_rgb(37, 75, 61),
                            Line::Village("Aldea nocturna") => egui::Color32::from_rgb(56, 52, 87),
                            Line::Village(..) | Line::Family(..) => BORDER,
                            Line::Group(..) => PANEL,
                            Line::Entry(..) if index % 2 == 0 => PANEL,
                            Line::Entry(..) => egui::Color32::TRANSPARENT,
                        };
                        ui.painter().rect_filled(rect, 4, background);
                        ui.add_space(8.0);
                        match &lines[index] {
                            Line::Village(label) => {
                                ui.label(RichText::new(*label).size(16.0).strong());
                            }
                            Line::Family(label) => {
                                ui.add_space(5.0);
                                ui.strong(*label);
                            }
                            Line::Group(label, count) => {
                                ui.add_space(12.0);
                                ui.colored_label(MUTED, format!("{label} · {count}"));
                            }
                            Line::Entry(id, name) => catalog_row(app, ui, *id, name, height),
                        }
                    },
                );
            }
        });
}

fn catalog_row(app: &mut App, ui: &mut Ui, id: GameId, name: &str, height: f32) {
    ui.push_id(id.0, |ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(8.0);
            if ui
                .small_button("Copiar")
                .on_hover_text("Copiar ID")
                .clicked()
            {
                app.send(Command::Copy(id.0.to_string()));
            }
            if ui.small_button("Editar").clicked() {
                app.dialog = Some(Dialog::Name {
                    id,
                    value: name.into(),
                });
            }
            let id_width = if ui.available_width() >= 140.0 {
                86.0
            } else {
                70.0
            };
            cell(ui, id.0.to_string(), id_width, height, MUTED, true);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(name).truncate())
                    .on_hover_text(name);
            });
        });
    });
}

fn audit(app: &mut App, ui: &mut Ui, s: &Snapshot) {
    ui.horizontal_wrapped(|ui| {
        if ui.button("+ Mantenimiento").clicked() {
            app.dialog = Some(Dialog::Maintenance { start: String::new(), end: String::new() });
        }
        if ui.button("Copiar Markdown").clicked() {
            use std::fmt::Write;
            let mut text = String::from("| Aldea | Mejora | Grupo | Captura anterior | Captura nueva | Nominal (ms) | Observado (ms) | Diferencia (ms) |\n|---|---|---|---|---|---:|---:|---:|\n");
            for row in s.drifts.iter().rev() {
                let clean = |value: &str| value.replace('|', "\\|").replace(['\n', '\r'], " ");
                let _ = writeln!(text, "| {} | {} | {} | {} | {} | {} | {} | {} |", clean(&row.account_name),
                    clean(&row.upgrade_name), clean(&row.id.group), time_label(row.previous), time_label(row.observed_at),
                    row.expected_ms, row.observed_ms, row.difference_ms);
            }
            app.send(Command::Copy(text));
        }
        if !s.drifts.is_empty() && ui.button("Limpiar").clicked() { app.send(Command::ClearDrifts); }
    });
    egui::ScrollArea::vertical().show(ui, |ui| {
        for &interval in s.maintenance.iter() {
            ui.horizontal_wrapped(|ui| {
                ui.monospace(format!(
                    "{} — {}",
                    time_label(interval.start),
                    time_label(interval.end)
                ));
                if ui.small_button("Quitar").clicked() {
                    app.send(Command::Maintenance(interval, false));
                }
            });
        }
        let mut batches = BTreeMap::<_, Vec<_>>::new();
        for row in s.drifts.iter() {
            batches
                .entry((
                    row.observed_at,
                    row.previous,
                    &row.account,
                    row.difference_ms,
                ))
                .or_default()
                .push(row);
        }
        for ((observed, previous, account, difference), rows) in batches.into_iter().rev() {
            let Some(first) = rows.first() else {
                continue;
            };
            panel(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.strong(&first.account_name);
                    if rows.len() == 1 {
                        ui.label(&first.upgrade_name);
                    }
                    ui.monospace(time_label(observed));
                    let signed = if difference >= 0 { "+" } else { "−" };
                    let time = crate::runtime::duration_text(
                        u64::try_from(difference.unsigned_abs()).unwrap_or(u64::MAX),
                    );
                    ui.colored_label(AMBER, format!("{signed}{time}"))
                        .on_hover_text(format!("{difference:+} ms"));
                });
                let details = |ui: &mut Ui| {
                    ui.label(format!("Captura anterior · {}", time_label(previous)));
                    for row in rows.iter() {
                        ui.horizontal_wrapped(|ui| {
                            if rows.len() > 1 {
                                ui.label(&row.upgrade_name);
                            }
                            ui.monospace(format!(
                                "Esperado {} ms · observado {} ms",
                                row.expected_ms, row.observed_ms
                            ));
                        });
                    }
                };
                egui::CollapsingHeader::new(if rows.len() == 1 {
                    "Detalle".into()
                } else {
                    format!("{} mejoras con el mismo desfase", rows.len())
                })
                .id_salt((account.as_str(), previous.0, observed.0, difference))
                .show(ui, details);
            });
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum AlertKind {
    Builders,
    Lab,
    Pets,
    Helpers,
    Forge,
    Bonus,
    Clock,
    MedalShop,
    Other,
}

impl AlertKind {
    pub(super) const ALL: [Self; 9] = [
        Self::Builders,
        Self::Lab,
        Self::Pets,
        Self::Helpers,
        Self::Forge,
        Self::Bonus,
        Self::Clock,
        Self::MedalShop,
        Self::Other,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Builders => "Constructores",
            Self::Lab => "Laboratorio",
            Self::Pets => "Mascotas",
            Self::Helpers => "Ayudantes",
            Self::Forge => "Forja",
            Self::Bonus => "Bonus",
            Self::Clock => "Reloj",
            Self::MedalShop => "Tienda de medallas",
            Self::Other => "Otras",
        }
    }

    fn from_target(target: &AlertTarget) -> Self {
        match target.source {
            AlertSource::Forge => Self::Forge,
            AlertSource::Clock => Self::Clock,
            AlertSource::Helper => Self::Helpers,
            AlertSource::Star => Self::Bonus,
            AlertSource::MedalShop => Self::MedalShop,
            AlertSource::MainUpgrade | AlertSource::NightUpgrade => {
                match serde_json::from_str::<cokencio_domain::Identity>(&target.element)
                    .map(|id| id.group)
                    .as_deref()
                {
                    Ok("builders" | "nightBuilders") => Self::Builders,
                    Ok("lab" | "starLab") => Self::Lab,
                    Ok("pets") => Self::Pets,
                    _ => Self::Other,
                }
            }
        }
    }
}

pub(super) fn alert_history(app: &mut App, ui: &mut Ui, s: &Snapshot) {
    ui.heading("Historial de alertas");
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(&mut app.show_scheduled_alerts, false, "Notificaciones");
        ui.selectable_value(&mut app.show_scheduled_alerts, true, "Próximos avisos")
            .on_hover_text("Preavisos y avisos que se activarán cuando termine un temporizador.");
    });
    ui.separator();
    if app.show_scheduled_alerts {
        scheduled_alerts(app, ui, s);
        return;
    }
    ui.collapsing("Tipos de notificación", |ui| {
        ui.horizontal_wrapped(|ui| {
            for kind in AlertKind::ALL {
                let mut selected = app.alert_filter.contains(&kind);
                if ui.checkbox(&mut selected, kind.label()).changed() {
                    if selected {
                        app.alert_filter.insert(kind);
                    } else {
                        app.alert_filter.remove(&kind);
                    }
                }
            }
        });
    });
    ui.add(egui::TextEdit::singleline(&mut app.alert_search).hint_text("Buscar aldea"));
    let query = app.alert_search.trim().to_lowercase();
    let matching_account = |tag: &Tag| {
        query.is_empty()
            || account_label(s, tag).to_lowercase().contains(&query)
            || tag.as_str().to_lowercase().contains(&query)
    };
    let show_helpers = app.alert_filter.contains(&AlertKind::Helpers);
    let filter = &app.alert_filter;
    let rows: Vec<_> = s
        .visible_alert_history()
        .rev()
        .filter(|entry| {
            filter.contains(&AlertKind::from_target(&entry.target))
                && matching_account(&entry.target.account)
        })
        .collect();
    let selected: std::collections::BTreeSet<_> = rows
        .iter()
        .map(|entry| entry.key())
        .filter(|key| app.selected_alerts.contains(key))
        .collect();
    if ui
        .add_enabled(
            !selected.is_empty(),
            egui::Button::new("Limpiar seleccionadas"),
        )
        .clicked()
        && app.send(Command::DismissAlerts(selected.clone()))
    {
        app.selected_alerts.retain(|key| !selected.contains(key));
    }
    if show_helpers {
        let known_helpers: std::collections::BTreeSet<_> = s
            .visible_alert_history()
            .filter(|entry| entry.target.source == AlertSource::Helper)
            .filter_map(|entry| {
                Some((
                    &entry.target.account,
                    GameId(entry.target.element.parse().ok()?),
                ))
            })
            .collect();
        let mut available = s
            .villages
            .iter()
            .filter(|village| matching_account(village.account.capture.tag()))
            .flat_map(|village| {
                village.helpers.iter().filter_map(|(&id, &clock)| {
                    let tag = village.account.capture.tag();
                    (village.helper_status(id, clock, &s.rules, s.now)
                        == cokencio_domain::HelperStatus::Free
                        && !known_helpers.contains(&(tag, id))
                        && clock.active_ms == 0
                        && clock.cooldown_ms == 0)
                        .then_some((village.account.display_name(), id))
                })
            })
            .peekable();
        if available.peek().is_some() {
            egui::CollapsingHeader::new("Ayudantes libres sin hora registrada")
                .default_open(true)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("available-helpers")
                        .max_height(105.0)
                        .show(ui, |ui| {
                            for (name, id) in available {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(name).strong());
                                    ui.label(cokencio_domain::display_name(&s.catalog, id));
                                });
                            }
                        });
                });
        }
    }
    if rows.is_empty() {
        ui.label("Sin alertas registradas");
        return;
    }
    let row_height = ui.spacing().interact_size.y.max(28.0);
    egui::ScrollArea::vertical()
        .id_salt("alert-rows")
        .show_rows(ui, row_height, rows.len(), |ui, visible| {
            for index in visible {
                let entry = rows[index];
                let target = &entry.target;
                let row_id = (
                    target.account.as_str(),
                    target.element.as_str(),
                    target.source as u8,
                    target.due.0,
                    entry.warning_minutes,
                );
                ui.push_id(row_id, |ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), row_height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            let age = s.now.0.saturating_sub(entry.at.0).max(0) as u64;
                            let time = format!("Hace {}", crate::runtime::duration_text(age));
                            board::activity_row(ui, time, MUTED, |ui| {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let key = entry.key();
                                        if ui
                                            .small_button("×")
                                            .on_hover_text("Quitar este aviso")
                                            .clicked()
                                            && app.send(Command::DismissAlerts(
                                                [key.clone()].into_iter().collect(),
                                            ))
                                        {
                                            app.selected_alerts.remove(&key);
                                        }
                                        if let Some(minutes) = entry.warning_minutes {
                                            ui.label(
                                                RichText::new(format!("−{minutes}m")).color(AMBER),
                                            )
                                            .on_hover_text(format!("Preaviso {minutes} min"));
                                        }
                                        if let Some(count) = entry.count.filter(|&count| count > 1)
                                        {
                                            ui.monospace(format!("×{count}"));
                                        }
                                        let type_width = ui.available_width() * 0.44;
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(type_width, 16.0),
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if let Some(id) = serde_json::from_str::<
                                                    cokencio_domain::Identity,
                                                >(
                                                    &entry.target.element
                                                )
                                                .ok()
                                                .and_then(|identity| identity.path.last().copied())
                                                {
                                                    board::name(app, ui, s, id);
                                                } else {
                                                    let name = match entry.target.source {
                                                        AlertSource::Forge => "Forja".into(),
                                                        AlertSource::Star => "Bonus".into(),
                                                        AlertSource::Clock => "Reloj".into(),
                                                        _ => crate::runtime::alert_name(
                                                            &s.catalog, target,
                                                        ),
                                                    };
                                                    ui.add(egui::Label::new(&name).truncate())
                                                        .on_hover_text(&name);
                                                }
                                            },
                                        );
                                        ui.with_layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                let mut selected =
                                                    app.selected_alerts.contains(&key);
                                                if ui
                                                    .checkbox(&mut selected, "")
                                                    .on_hover_text("Seleccionar aviso")
                                                    .changed()
                                                {
                                                    if selected {
                                                        app.selected_alerts.insert(key);
                                                    } else {
                                                        app.selected_alerts.remove(&key);
                                                    }
                                                }
                                                let account =
                                                    account_label(s, &entry.target.account);
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(account).strong(),
                                                    )
                                                    .truncate(),
                                                )
                                                .on_hover_text(account);
                                            },
                                        );
                                    },
                                );
                            });
                        },
                    );
                });
            }
        });
}

fn scenario_controls(app: &mut App, ui: &mut Ui, report: &crate::scenario::Report) {
    ui.heading("Laboratorio de alertas");
    ui.horizontal_wrapped(|ui| {
        let setup = &mut app.scenario;
        ui.add(
            egui::DragValue::new(&mut setup.accounts)
                .range(1..=50)
                .prefix("Cuentas "),
        );
        ui.add(
            egui::DragValue::new(&mut setup.rounds)
                .range(1..=50)
                .prefix("Rondas "),
        );
        ui.add(egui::DragValue::new(&mut setup.seed).prefix("Semilla "));
        ui.add(
            egui::DragValue::new(&mut setup.seconds)
                .range(8..=600)
                .prefix("Ventana ")
                .suffix(" s"),
        );
        ui.add(
            egui::DragValue::new(&mut setup.interval)
                .range(1..=5)
                .prefix("Audio cada ")
                .suffix(" s"),
        );
    });
    ui.horizontal_wrapped(|ui| {
        let setup = &mut app.scenario;
        ui.checkbox(&mut setup.stress, "Ráfagas cada 2 s");
        ui.checkbox(&mut setup.potion, "Pócimas");
        ui.checkbox(&mut setup.food, "Comidas");
        ui.checkbox(&mut setup.helper, "Ayudantes");
        ui.checkbox(&mut setup.clock, "Aceleración del Reloj");
        ui.checkbox(&mut setup.audio, "Sonido");
    });
    ui.horizontal_wrapped(|ui| {
        if ui
            .button(if report.active {
                "Reiniciar prueba"
            } else {
                "Iniciar prueba"
            })
            .clicked()
        {
            app.send(Command::RunScenario(app.scenario));
        }
        if report.active && ui.button("Detener repeticiones").clicked() {
            app.send(Command::StopScenario);
        }
    });
    if report.round > 0 {
        ui.label(format!(
            "Ronda {}/{} · {}/{} avisos recibidos · {} faltantes acumulados",
            report.round, report.rounds, report.received, report.expected, report.total_missing,
        ));
        ui.label(format!(
            "Pico de {} vencimientos por ciclo · {} en un lote de audio · ciclo más lento {} ms",
            report.history_batch, report.sound_batch, report.max_poll_ms,
        ));
        for example in &report.examples {
            ui.label(example);
        }
    }
}

fn scheduled_alerts(app: &mut App, ui: &mut Ui, s: &Snapshot) {
    if let Some(report) = &s.lab {
        scenario_controls(app, ui, report);
    } else {
        let mut config = s.config.clone();
        ui.horizontal_wrapped(|ui| {
            if ui
                .checkbox(&mut config.mute_all, "Silenciar todo")
                .changed()
                | ui.checkbox(&mut config.pause_warnings, "Pausar preavisos")
                    .changed()
            {
                app.send(Command::SaveConfig(Box::new(config)));
            }
            if ui.button("Abrir laboratorio de alertas").clicked() {
                app.send(Command::OpenLab);
            }
        });
    }
    ui.collapsing("Silencio sonoro por cuenta", |ui| {
        ui.horizontal_wrapped(|ui| {
            for village in s.villages.iter() {
                let mut muted = village.account.metadata.mute_alerts;
                if ui
                    .checkbox(&mut muted, village.account.display_name())
                    .changed()
                {
                    app.send(Command::Edit(
                        village.account.capture.tag().clone(),
                        Edit::MuteAlerts(muted),
                    ));
                }
            }
        });
    });
    let remaining: Vec<_> = s
        .alerts
        .iter()
        .filter(|alert| alert.scheduled >= s.now && alert.target.source != AlertSource::MedalShop)
        .collect();
    if remaining.is_empty() {
        ui.label("Sin próximos avisos");
        return;
    }
    let height = ui.spacing().interact_size.y;
    egui::ScrollArea::vertical()
        .id_salt("scheduled-alerts")
        .show_rows(ui, height, remaining.len() + 1, |ui, visible| {
            for index in visible {
                let (time, account, item, color, detail) = if index == 0 {
                    (
                        "Tiempo".into(),
                        "Cuenta",
                        "Actividad".into(),
                        MUTED,
                        String::new(),
                    )
                } else {
                    let row = remaining[index - 1];
                    let name = crate::runtime::alert_name(&s.catalog, &row.target);
                    let (item, color) = if let Some(minutes) = row.warning_minutes {
                        (format!("−{minutes}m · {name}"), AMBER)
                    } else {
                        (name, INK)
                    };
                    let countdown =
                        crate::runtime::duration_text(row.scheduled.0.abs_diff(s.now.0));
                    let detail = format!(
                        "{item}\n{} · {}",
                        time_label(row.scheduled),
                        tone_name(row.tone)
                    );
                    (
                        countdown,
                        account_label(s, &row.target.account),
                        item,
                        color,
                        detail,
                    )
                };
                ui.horizontal(|ui| {
                    let width = ui.available_width();
                    cell(ui, time, (width * 0.22).min(84.0), height, MUTED, index > 0);
                    cell(
                        ui,
                        account,
                        (width * 0.30).min(160.0),
                        height,
                        if index == 0 { MUTED } else { INK },
                        false,
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let label = egui::Label::new(RichText::new(item).color(color).size(13.0))
                            .truncate();
                        let response = ui.add(label);
                        if index > 0 {
                            response.on_hover_text(detail);
                        }
                    });
                });
            }
        });
}

fn panel<R>(ui: &mut Ui, content: impl FnOnce(&mut Ui) -> R) {
    Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(5)
        .inner_margin(Margin::symmetric(8, 5))
        .show(ui, content);
}

pub(super) fn open_drive_settings(app: &mut App, config: &Config) {
    app.preferences
        .get_or_insert_with(|| Preferences::new(config))
        .area = SettingsArea::Data;
}

fn settings(app: &mut App, ui: &mut Ui, s: &Snapshot) {
    let width = ui.available_width().min(850.0);
    let height = ui.available_height();
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space((ui.available_width() - width) * 0.5);
        ui.allocate_ui_with_layout(
            egui::vec2(width, height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 7.0);
                settings_form(app, ui, s);
            },
        );
    });
}

fn settings_form(app: &mut App, ui: &mut Ui, s: &Snapshot) {
    let mut p = app
        .preferences
        .take()
        .unwrap_or_else(|| Preferences::new(&s.config));
    let current_palette = palette(&s.config);
    if p.original_palette != current_palette {
        p.original_palette = current_palette;
        p.config.colors = s.config.colors.clone();
    }
    ui.heading("Preferencias");
    let mut save = false;
    ui.horizontal_wrapped(|ui| {
        for (area, label) in [
            (SettingsArea::Interface, "Interfaz"),
            (SettingsArea::Notifications, "Sonido y avisos"),
            (SettingsArea::Colors, "Colores"),
            (SettingsArea::Data, "Datos y Drive"),
        ] {
            ui.selectable_value(&mut p.area, area, label);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            save = ui
                .button(RichText::new("Guardar ajustes").strong().color(GREEN))
                .clicked();
        });
    });
    ui.separator();
    egui::ScrollArea::vertical()
        .id_salt(("settings-sections", p.area as u8))
        .auto_shrink([false, false])
        .show(ui, |ui| match p.area {
            SettingsArea::Notifications => {
                settings_section(ui, "Reproducción y preavisos", |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(&mut p.config.mute_all, "Silenciar avisos");
                        ui.checkbox(&mut p.config.pause_warnings, "Pausar preavisos");
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.add(
                            egui::Slider::new(&mut p.config.volume_percent, 10..=100)
                                .suffix(" %")
                                .text("Volumen"),
                        );
                        ui.add(
                            egui::Slider::new(&mut p.config.audio_interval_seconds, 1..=5)
                                .suffix(" s")
                                .text("Cadencia"),
                        );
                        ui.label("Preavisos (min)");
                        input(ui, &mut p.warnings, "15, 10, 5");
                    });
                    let preview_volume = p.config.volume_percent;
                    if crate::native::sound::SPEECH_SUPPORTED {
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(&mut p.config.speech_alerts, "Leer avisos individuales")
                                .on_hover_text("Anuncia la cuenta y la actividad. Los avisos cercanos entre sí se indican con un tono.");
                            if ui.button("Probar voz").clicked() {
                                app.send(Command::TestSpeech(
                                    preview_volume,
                                    optional_path(&p.piper_executable),
                                    optional_path(&p.piper_model),
                                ));
                            }
                        });
                        ui.collapsing("Voz neuronal Piper", |ui| {
                            input(ui, &mut p.piper_executable, "Ruta al ejecutable Piper");
                            input(ui, &mut p.piper_model, "Ruta al modelo de voz (.onnx)");
                        });
                    }
                    egui::Grid::new("settings-tones")
                        .spacing(egui::vec2(12.0, 5.0))
                        .show(ui, |ui| {
                            for (tone, selected) in [
                                (Tone::Principal, &mut p.config.tones.principal),
                                (Tone::Auxiliary, &mut p.config.tones.auxiliar),
                                (Tone::Helper, &mut p.config.tones.ayudante),
                            ] {
                                let mut variant = selected
                                    .as_deref()
                                    .and_then(|value| value.parse().ok())
                                    .unwrap_or(0);
                                ui.label(tone_name(tone));
                                ui.add(egui::Slider::new(&mut variant, 0..=2));
                                *selected = Some(variant.to_string());
                                if ui.small_button("Probar").clicked() {
                                    app.send(Command::TestTone(tone, variant, preview_volume));
                                }
                                ui.end_row();
                            }
                        });
                });
            }
            SettingsArea::Interface => {
                settings_section(ui, "Portapapeles", |ui| {
                    ui.checkbox(&mut p.config.auto_listen, "Escucha automática");
                    let mut always_show = !p.config.smart_paste;
                    if ui.checkbox(&mut always_show, "Mostrar siempre el botón Pegar").changed() {
                        p.config.smart_paste = !always_show;
                    }
                });
                settings_section(ui, "Pestañas visibles", |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for (page, label) in TABS {
                            if let Some(key) = page.visibility_key() {
                                let mut shown = page.visible(&p.config);
                                if ui
                                    .checkbox(&mut shown, format!("Mostrar {label}"))
                                    .changed()
                                {
                                    let hidden = p
                                        .config
                                        .extra
                                        .entry(HIDDEN_TABS_KEY.into())
                                        .or_insert_with(|| serde_json::Value::Array(Vec::new()));
                                    if !hidden.is_array() {
                                        *hidden = serde_json::Value::Array(Vec::new());
                                    }
                                    if let Some(tabs) = hidden.as_array_mut() {
                                        tabs.retain(|tab| tab.as_str() != Some(key));
                                        if !shown {
                                            tabs.push(key.into());
                                        }
                                    }
                                }
                            }
                        }
                    });
                });
                settings_section(ui, "Cuentas y calendario", |ui| {
                    ui.horizontal_wrapped(|ui| {
                        setting_choice(
                            ui,
                            &mut p.config,
                            "accountSort",
                            "Orden",
                            &[("", "Manual"), ("urgency", "Urgencia")],
                        );
                        setting_choice(
                            ui,
                            &mut p.config,
                            "accountFilter",
                            "Filtro de cuentas",
                            &[
                                ("", "Todas"),
                                ("builders", "Constructores libres"),
                                ("lab", "Lab libre"),
                                ("pets", "Mascotas libres"),
                                ("helpers", "Ayudantes libres"),
                                ("boost", "Aceleradas"),
                            ],
                        );
                    });
                    let mut text_size = text_size_percent(&p.config);
                    if ui
                        .add(
                            egui::Slider::new(&mut text_size, TEXT_SIZE_RANGE)
                                .suffix(" %")
                                .text("Tamaño del texto"),
                        )
                        .changed()
                    {
                        p.config
                            .extra
                            .insert(TEXT_SIZE_KEY.into(), text_size.into());
                    }
                    let mut card_width = board::card_width(&p.config);
                    if ui
                        .add(
                            egui::Slider::new(&mut card_width, board::CARD_WIDTH_RANGE)
                                .text("Ancho de las tarjetas"),
                        )
                        .changed()
                    {
                        p.config
                            .extra
                            .insert(board::CARD_WIDTH_KEY.into(), card_width.into());
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Cierre de recompensas");
                        input(ui, &mut p.rewards_deadline, "AAAA-MM-DD HH:MM");
                    });
                });
            }
            SettingsArea::Colors => {
                settings_section(ui, "Colores", |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let mut minutes = board::visual_warning_minutes(&p.config);
                        if ui
                            .add(
                                egui::Slider::new(&mut minutes, board::VISUAL_WARNING_RANGE)
                                    .text("Preaviso visual (min)"),
                            )
                            .changed()
                        {
                            p.config
                                .extra
                                .insert(board::VISUAL_WARNING_KEY.into(), minutes.into());
                        }
                        for (key, label, mut color) in [
                            (
                                CARD_FREE_COLOR_KEY,
                                "Libre en tarjetas",
                                board::free_color(&p.config),
                            ),
                            (
                                CARD_WORKING_COLOR_KEY,
                                "En curso en tarjetas",
                                board::working_color(&p.config),
                            ),
                        ] {
                            if ui.color_edit_button_srgba(&mut color).changed() {
                                let value =
                                    format!("#{:02X}{:02X}{:02X}", color.r(), color.g(), color.b());
                                p.config.extra.insert(key.into(), value.into());
                            }
                            ui.label(label);
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        for (key, label) in CARD_TEXT_COLORS {
                            let mut color = board::text_color(&p.config, key);
                            if ui.color_edit_button_srgba(&mut color).changed() {
                                let value =
                                    format!("#{:02X}{:02X}{:02X}", color.r(), color.g(), color.b());
                                p.config.extra.insert(key.into(), value.into());
                            }
                            ui.label(label);
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        for (label, value) in [
                            ("Libre en Radar", &mut p.config.colors.action),
                            ("Próximo", &mut p.config.colors.imminent),
                            ("Acelerado", &mut p.config.colors.accelerated),
                            ("Ocupado", &mut p.config.colors.normal),
                        ] {
                            if let Some(mut color) = hex_color(value) {
                                if ui.color_edit_button_srgba(&mut color).changed() {
                                    *value = format!(
                                        "#{:02X}{:02X}{:02X}",
                                        color.r(),
                                        color.g(),
                                        color.b()
                                    );
                                }
                            }
                            ui.label(label);
                        }
                        if ui.button("Restaurar colores").clicked() {
                            p.config.extra.remove(CARD_FREE_COLOR_KEY);
                            p.config.extra.remove(CARD_WORKING_COLOR_KEY);
                            for (key, _) in CARD_TEXT_COLORS {
                                p.config.extra.remove(key);
                            }
                            app.send(Command::ResetColors);
                        }
                    });
                });
            }
            SettingsArea::Data => {
                settings_section(ui, "Capturas", |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Carpeta de capturas");
                        input(ui, &mut p.folder, "Ruta de la carpeta");
                        if ui.button("Exportar héroes").clicked() {
                            app.send(Command::ExportHeroes);
                        }
                    });
                });
                settings_section(ui, "Archivos", |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for (kind, detail) in [
                            (FileKind::Capture, "JSON de una aldea con tag y timestamp"),
                            (FileKind::Legacy, "Archivo cuentas_coc_web.json del proyecto anterior"),
                            (FileKind::Catalog, "Diccionario de nombres por ID"),
                            (FileKind::Backup, "Sustituye los datos locales con un respaldo de Cokencio"),
                            (FileKind::Export, "Guarda un respaldo de Cokencio"),
                        ] {
                            if ui.button(file_kind(kind)).on_hover_text(detail).clicked() {
                                app.dialog = Some(Dialog::File { path: String::new(), kind });
                            }
                        }
                    });
                });
                settings_section(ui, "Google Drive", |ui| {
                    let configured = s.drive_available
                        || s.config.extra.contains_key(OAUTH_CLIENT_ID_KEY);
                    ui.horizontal_wrapped(|ui| {
                        let (label, color) = super::drive(s.drive);
                        let label = if s.drive_disconnecting { "Desconectando" } else if configured {
                            label.trim_start_matches("Drive · ")
                        } else { "Sin configurar" };
                        ui.colored_label(color, label);
                        let busy = s.drive_connecting || s.drive_disconnecting
                            || matches!(s.drive, cokencio_storage::drive::Status::Conectando | cokencio_storage::drive::Status::Sincronizando);
                        let reconnect = s.config.sync.enabled && matches!(s.drive,
                            cokencio_storage::drive::Status::ErrorPermisos | cokencio_storage::drive::Status::Offline);
                        if configured && (!s.config.sync.enabled || reconnect) && !busy
                            && ui.button(if reconnect { "Reconectar con Google" } else { "Conectar con Google" }).clicked() {
                            app.send(Command::ConnectDrive);
                        }
                        if s.config.sync.enabled && ui.button("Desconectar").clicked() {
                            app.send(Command::DisconnectDrive);
                        }
                        if s.drive_connecting && ui.button("Cancelar conexión").clicked() {
                            app.send(Command::CancelDrive);
                        }
                        if s.config.sync.enabled && !busy && ui.button("Sincronizar ahora").clicked() {
                            app.send(Command::SyncDrive);
                        }
                        ui.hyperlink_to(
                            "Privacidad",
                            "https://matarranas.github.io/Cokencio/privacidad.html",
                        );
                    });
                    if app.mobile {
                        ui.collapsing("OAuth", |ui| {
                            input(ui, &mut p.oauth, "ID de cliente");
                            input(ui, &mut p.redirect, "URI de retorno");
                            input(ui, &mut p.callback, "URI de autorización");
                            if ui.button("Completar autorización").clicked() {
                                app.send(Command::DriveCallback(std::mem::take(&mut p.callback)));
                            }
                        });
                    } else {
                        let load_client = |app: &mut App, ui: &mut Ui| {
                            if ui.button(file_kind(FileKind::OAuth)).clicked() {
                                app.dialog = Some(Dialog::File { path: String::new(), kind: FileKind::OAuth });
                            }
                        };
                        ui.collapsing("Configuración avanzada", |ui| load_client(app, ui));
                    }
                });
            }
        });
    if save {
        let deadline = if p.rewards_deadline.trim().is_empty() {
            Ok(None)
        } else {
            parse_time(&p.rewards_deadline)
                .map(Some)
                .ok_or("Cierre de recompensas inválido. Usa AAAA-MM-DD HH:MM.")
        };
        match warnings(&p.warnings).and_then(|minutes| deadline.map(|at| (minutes, at))) {
            Ok((minutes, at)) => {
                if let Some(at) = at {
                    p.config
                        .extra
                        .insert(board::REWARDS_DEADLINE_KEY.into(), at.0.into());
                } else {
                    p.config.extra.remove(board::REWARDS_DEADLINE_KEY);
                }
                p.config.warning_minutes = minutes;
                p.config.piper_executable = optional_path(&p.piper_executable);
                p.config.piper_model = optional_path(&p.piper_model);
                p.config.import_folder =
                    (!p.folder.trim().is_empty()).then(|| p.folder.trim().into());
                p.config.sync.enabled = s.config.sync.enabled;
                if app.mobile {
                    set_extra(&mut p.config, OAUTH_CLIENT_ID_KEY, &p.oauth);
                    set_extra(&mut p.config, "oauthRedirect", &p.redirect);
                } else {
                    for key in [OAUTH_CLIENT_ID_KEY, OAUTH_SAVED_SECRET_KEY] {
                        if let Some(value) = s.config.extra.get(key) {
                            p.config.extra.insert(key.into(), value.clone());
                        } else {
                            p.config.extra.remove(key);
                        }
                    }
                }
                app.send(Command::SaveConfig(Box::new(p.config.clone())));
            }
            Err(error) => app.notice(error),
        }
    }
    app.preferences = Some(p);
}

fn settings_section(ui: &mut Ui, name: &str, content: impl FnOnce(&mut Ui)) {
    ui.push_id(name, |ui| {
        Frame::new()
            .fill(PANEL)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(7)
            .inner_margin(Margin::same(14))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(RichText::new(name).strong().size(16.0));
                ui.separator();
                content(ui);
            });
        ui.add_space(9.0);
    });
}

fn optional_path(text: &str) -> Option<PathBuf> {
    let path = text.trim();
    (!path.is_empty()).then(|| PathBuf::from(path))
}

fn setting_choice(
    ui: &mut Ui,
    config: &mut Config,
    key: &str,
    label: &str,
    options: &[(&str, &str)],
) {
    ui.label(label);
    let mut value = extra(config, key);
    let shown = options
        .iter()
        .find_map(|(option, name)| (*option == value).then_some(*name))
        .unwrap_or(label);
    egui::ComboBox::from_id_salt(key)
        .selected_text(shown)
        .show_ui(ui, |ui| {
            for &(option, name) in options {
                ui.selectable_value(&mut value, option.to_owned(), name);
            }
        });
    set_extra(config, key, &value);
}

fn palette(config: &Config) -> [String; 4] {
    let colors = &config.colors;
    [
        colors.action.clone(),
        colors.imminent.clone(),
        colors.accelerated.clone(),
        colors.normal.clone(),
    ]
}

fn extra(config: &Config, key: &str) -> String {
    config
        .extra
        .get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .into()
}

fn set_extra(config: &mut Config, key: &str, value: &str) {
    if value.trim().is_empty() {
        config.extra.remove(key);
    } else {
        config
            .extra
            .insert(key.into(), serde_json::Value::String(value.trim().into()));
    }
}

fn warnings(text: &str) -> Result<Vec<u32>, &'static str> {
    let mut values = text
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::parse::<u32>)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "Preavisos inválidos.")?;
    if values.contains(&0) {
        return Err("Los preavisos deben ser mayores que cero.");
    }
    values.sort_unstable();
    values.dedup();
    Ok(values)
}

fn account_label<'a>(s: &'a Snapshot, tag: &'a Tag) -> &'a str {
    s.villages
        .iter()
        .find(|v| v.account.capture.tag() == tag)
        .map_or(tag.as_str(), |v| v.account.display_name())
}

fn tone_name(tone: Tone) -> &'static str {
    match tone {
        Tone::Principal => "Principal",
        Tone::Auxiliary => "Auxiliar",
        Tone::Helper => "Ayudante",
    }
}

fn time_label(at: UnixMillis) -> String {
    DateTime::from_timestamp_millis(at.0).map_or_else(
        || at.0.to_string(),
        |value| {
            value
                .with_timezone(&Local)
                .format("%d/%m/%Y %H:%M:%S")
                .to_string()
        },
    )
}

fn parse_time(value: &str) -> Option<UnixMillis> {
    if let Ok(time) = DateTime::parse_from_rfc3339(value.trim()) {
        return Some(UnixMillis(time.timestamp_millis()));
    }
    let local = NaiveDateTime::parse_from_str(value.trim(), "%Y-%m-%d %H:%M")
        .ok()?
        .and_local_timezone(Local)
        .single()?;
    Some(UnixMillis(local.timestamp_millis()))
}
