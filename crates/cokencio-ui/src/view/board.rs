use super::{cell, hex_color, App, Dialog, AMBER, BG, BORDER, GREEN, INK, MUTED, PANEL};
use crate::runtime::{
    duration_text, Command, Snapshot, Village, CARD_BUILDERS_COLOR_KEY, CARD_FREE_COLOR_KEY,
    CARD_HELPERS_COLOR_KEY, CARD_LAB_COLOR_KEY, CARD_PETS_COLOR_KEY, CARD_UPGRADE_COLOR_KEY,
    CARD_WORKING_COLOR_KEY,
};
use chrono::{DateTime, Datelike, Days};
use cokencio_domain::{
    available_slots, display_name, quick_timer_23h, quick_timer_for, AlertSource, Boost,
    Completion, Edit, Field, GameId, HelperStatus, Tracker, UnixMillis, Upgrade,
};
use eframe::egui::{self, Color32, Frame, Margin, RichText, Sense, Stroke, Ui};

pub const CARD_WIDTH_RANGE: std::ops::RangeInclusive<u64> = 250..=560;
pub const CARD_WIDTH_KEY: &str = "accountCardWidth";

pub fn card_width(config: &cokencio_storage::Config) -> u64 {
    config
        .extra
        .get(CARD_WIDTH_KEY)
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(300)
        .clamp(*CARD_WIDTH_RANGE.start(), *CARD_WIDTH_RANGE.end())
}

const ATTENTION: Color32 = Color32::from_rgb(255, 125, 129);

pub const VISUAL_WARNING_KEY: &str = "cardWarningMinutes";
pub const VISUAL_WARNING_RANGE: std::ops::RangeInclusive<u64> = 0..=180;

fn card_color(config: &cokencio_storage::Config, key: &str, fallback: Color32) -> Color32 {
    config
        .extra
        .get(key)
        .and_then(serde_json::Value::as_str)
        .and_then(hex_color)
        .unwrap_or(fallback)
}

pub fn free_color(config: &cokencio_storage::Config) -> Color32 {
    card_color(config, CARD_FREE_COLOR_KEY, ATTENTION)
}

pub fn working_color(config: &cokencio_storage::Config) -> Color32 {
    card_color(config, CARD_WORKING_COLOR_KEY, GREEN)
}

pub fn text_color(config: &cokencio_storage::Config, key: &str) -> Color32 {
    let fallback = if key == CARD_UPGRADE_COLOR_KEY {
        INK
    } else {
        MUTED
    };
    card_color(config, key, fallback)
}

pub fn visual_warning_minutes(config: &cokencio_storage::Config) -> u64 {
    config
        .extra
        .get(VISUAL_WARNING_KEY)
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(30)
        .min(*VISUAL_WARNING_RANGE.end())
}

fn card_due_soon(s: &Snapshot, remaining_ms: u64) -> bool {
    remaining_ms < visual_warning_minutes(&s.config) * 60_000
}

fn card_countdown_color(s: &Snapshot, remaining_ms: u64) -> Color32 {
    if card_due_soon(s, remaining_ms) {
        semantic(s, AMBER)
    } else {
        working_color(&s.config)
    }
}

pub const REWARDS_DEADLINE_KEY: &str = "clanRewardsDeadlineUtcMs";

const EVENT_ADVANCE_MS: i64 = 12 * 60 * 60 * 1_000;

#[derive(Clone, Copy)]
struct EventWindow {
    cycle: UnixMillis,
    start: UnixMillis,
    end: UnixMillis,
}

impl EventWindow {
    fn active(self, now: UnixMillis) -> bool {
        self.start <= now && now < self.end
    }
}

fn at_utc(date: chrono::NaiveDate, hour: u32) -> Option<UnixMillis> {
    Some(UnixMillis(
        date.and_hms_opt(hour, 0, 0)?.and_utc().timestamp_millis(),
    ))
}

fn raid_window(now: UnixMillis) -> Option<EventWindow> {
    let date = DateTime::from_timestamp_millis(now.0)?.date_naive();
    let since_friday = (date.weekday().num_days_from_monday() + 3) % 7;
    let mut friday = date.checked_sub_days(Days::new(since_friday.into()))?;
    if now >= at_utc(friday.checked_add_days(Days::new(3))?, 7)? {
        friday = friday.checked_add_days(Days::new(7))?;
    }
    let start = at_utc(friday, 7)?;
    Some(EventWindow {
        cycle: start,
        start,
        end: at_utc(friday.checked_add_days(Days::new(3))?, 7)?,
    })
}

fn clan_windows(s: &Snapshot) -> Option<(EventWindow, EventWindow)> {
    let date = DateTime::from_timestamp_millis(s.now.0)?.date_naive();
    let mut start_date = date.with_day(22)?;
    if s.now < UnixMillis(at_utc(start_date, 8)?.0.saturating_sub(EVENT_ADVANCE_MS)) {
        start_date = start_date.with_day(1)?.pred_opt()?.with_day(22)?;
    }
    let start = at_utc(start_date, 8)?;
    let end_date = start_date.with_day(28)?;
    let end = at_utc(end_date, 8)?;
    let estimate = at_utc(end_date.checked_add_days(Days::new(7))?, 8)?;
    let deadline = s
        .config
        .extra
        .get(REWARDS_DEADLINE_KEY)
        .and_then(serde_json::Value::as_i64)
        .map(UnixMillis)
        .filter(|deadline| deadline.0.abs_diff(estimate.0) < 7 * 24 * 60 * 60 * 1_000);
    Some((
        EventWindow {
            cycle: start,
            start,
            end,
        },
        EventWindow {
            cycle: start,
            start: end,
            end: deadline.unwrap_or(estimate),
        },
    ))
}

fn trader_week(now: UnixMillis) -> Option<UnixMillis> {
    let date = DateTime::from_timestamp_millis(now.0)?.date_naive();
    let since_tuesday = (date.weekday().num_days_from_monday() + 6) % 7;
    let mut tuesday = date.checked_sub_days(Days::new(since_tuesday.into()))?;
    if at_utc(tuesday, 8)? > now {
        tuesday = tuesday.checked_sub_days(Days::new(7))?;
    }
    at_utc(tuesday, 8)
}

pub fn clan_events(app: &mut App, ui: &mut Ui, s: &Snapshot, v: &Village, show_completed: bool) {
    let Some((games, rewards)) = clan_windows(s) else {
        return;
    };
    let Some(raid) = raid_window(s.now) else {
        return;
    };
    let mut events = v.account.metadata.events.clone();
    let legacy_edit = v
        .account
        .metadata
        .sync_versions
        .get(&Field::Events)
        .map(|version| UnixMillis(version.edited_at_ms));
    let mut pending = [
        (
            "Juegos del Clan · Puntos",
            games,
            &mut events.cg_done,
            &mut events.games_cycle,
        ),
        (
            "Capital",
            raid,
            &mut events.raid_done,
            &mut events.raid_cycle,
        ),
        (
            "Juegos del Clan · Recompensas",
            rewards,
            &mut events.cg_claimed,
            &mut events.rewards_cycle,
        ),
    ]
    .into_iter()
    .filter_map(|(label, window, marked, cycle)| {
        if cycle.is_none() {
            *marked &= legacy_edit.is_some_and(|at| window.active(at));
            if *marked {
                *cycle = Some(window.cycle);
            }
        }
        let completed = *marked && *cycle == Some(window.cycle);
        let active = window.active(s.now);
        let upcoming =
            s.now < window.start && window.start.0.abs_diff(s.now.0) <= EVENT_ADVANCE_MS as u64;
        ((!completed || show_completed) && (active || upcoming))
            .then_some((label, window, marked, cycle, active, completed))
    })
    .peekable();
    let week = trader_week(s.now);
    let trader_visible = week.is_some_and(|week| {
        show_completed
            || events.trader_lab_week != Some(week)
            || events.trader_pets_week != Some(week)
    });
    let completed: Vec<_> = s
        .rules
        .groups
        .iter()
        .filter(|(group, _)| visible_group(s, v, group))
        .flat_map(|(group, _)| available_completions(s, v, group, slots(s, v, group).0))
        .collect();
    let medal_shop = v
        .account
        .metadata
        .medal_shop_at
        .filter(|at| !show_completed && *at <= s.now);
    if pending.peek().is_none() && !trader_visible && completed.is_empty() && medal_shop.is_none() {
        return;
    }

    let mut changed = false;
    activity_block(
        ui,
        RichText::new("Actividades").color(MUTED),
        false,
        None,
        &[],
        |ui| {
            if let Some(at) = medal_shop {
                let elapsed = duration_text(at.0.abs_diff(s.now.0));
                if checklist_row(
                    ui,
                    s,
                    crate::runtime::MEDAL_SHOP_ACTIVITY,
                    elapsed,
                    &mut false,
                    true,
                ) {
                    app.send(Command::Edit(
                        v.account.capture.tag().clone(),
                        Edit::MedalShop(Some(cokencio_domain::MEDAL_SHOP_WEEK_MINUTES)),
                    ));
                }
            }
            for (label, window, marked, cycle, active, completed) in pending {
                let deadline = if active { window.end } else { window.start };
                let time = duration_text(deadline.0.abs_diff(s.now.0));
                let mut done = completed;
                if checklist_row(ui, s, label, time, &mut done, active) {
                    *marked = done;
                    *cycle = Some(window.cycle);
                    changed = true;
                }
            }
            if let Some(week) = week.filter(|_| trader_visible) {
                ui.label(RichText::new("Mercader").size(11.0).strong().color(MUTED));
                let reset = week.0.saturating_add(7 * 24 * 60 * 60 * 1_000);
                let remaining = duration_text(reset.abs_diff(s.now.0));
                for (label, purchased) in [
                    ("Pócima de investigación", &mut events.trader_lab_week),
                    ("Pócima de mascotas", &mut events.trader_pets_week),
                ] {
                    let mut done = *purchased == Some(week);
                    if (show_completed || !done)
                        && checklist_row(ui, s, label, remaining.clone(), &mut done, true)
                    {
                        *purchased = done.then_some(week);
                        changed = true;
                    }
                }
            }
            for (entry, count) in completed {
                if let Some(&id) = entry.id.path.last() {
                    let name = display_name(&s.catalog, id);
                    let name = if count > 1 {
                        format!("×{count} {name}")
                    } else {
                        name
                    };
                    let elapsed = duration_text(s.now.0.abs_diff(entry.estimated_at.0));
                    checklist_row(
                        ui,
                        s,
                        &format!("Terminó: {name}"),
                        elapsed,
                        &mut true,
                        false,
                    );
                }
            }
        },
    );
    if changed {
        app.send(Command::Edit(
            v.account.capture.tag().clone(),
            Edit::Events(events),
        ));
    }
}

fn checklist_row(
    ui: &mut Ui,
    s: &Snapshot,
    label: &str,
    time: String,
    done: &mut bool,
    enabled: bool,
) -> bool {
    let color = if *done { MUTED } else { semantic(s, AMBER) };
    let mut changed = false;
    activity_row(ui, time, color, |ui| {
        changed = ui
            .add_enabled(
                enabled,
                egui::Checkbox::new(done, RichText::new(label).size(12.0)),
            )
            .changed();
    });
    changed
}

fn ordered(s: &Snapshot) -> Vec<&Village> {
    let mut villages: Vec<_> = s.villages.iter().collect();
    villages.sort_by_key(|v| (v.account.metadata.order, v.account.capture.tag()));
    villages
}

fn sort_like_accounts(s: &Snapshot, villages: &mut [&Village]) {
    if s.config
        .extra
        .get("accountSort")
        .and_then(serde_json::Value::as_str)
        == Some("urgency")
    {
        villages.sort_by_cached_key(|v| {
            (
                slots(s, v, "builders").0 == 0 && slots(s, v, "lab").0 == 0,
                next(s, v).map_or(UnixMillis(i64::MAX), |(_, at)| at),
            )
        });
    }
}

pub fn accounts(app: &mut App, ui: &mut Ui, s: &Snapshot) {
    let mut villages = ordered(s);
    if let Some(filter) = s
        .config
        .extra
        .get("accountFilter")
        .and_then(serde_json::Value::as_str)
    {
        villages.retain(|v| match filter {
            "builders" | "lab" | "pets" => slots(s, v, filter).0 > 0,
            "helpers" => helpers(s, v) > 0,
            "boost" => active(s, v).any(|u| boosted(s, u)),
            _ => true,
        });
    }
    sort_like_accounts(s, &mut villages);
    if villages.is_empty() {
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("account-grid")
        .show(ui, |ui| {
            let available = ui.available_width();
            let gap = ui.spacing().item_spacing.x;
            let width = (card_width(&s.config) as f32).min(available);
            let cols = (((available + gap) / (width + gap)) as usize).clamp(1, 5);
            for row in villages.chunks(cols) {
                let rendered = ui.horizontal_top(|ui| {
                    row.iter()
                        .map(|v| {
                            ui.push_id(v.account.capture.tag().as_str(), |ui| {
                                ui.allocate_ui_with_layout(
                                    egui::vec2(width, 0.0),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| card(app, ui, s, v, width),
                                )
                                .inner
                            })
                            .inner
                        })
                        .collect::<Vec<_>>()
                });
                for (shape, mut rect, color) in rendered.inner {
                    rect.max.y = rendered.response.rect.bottom();
                    ui.painter()
                        .set(shape, egui::Shape::rect_filled(rect, 6, PANEL));
                    ui.painter().rect_stroke(
                        rect,
                        6,
                        Stroke::new(1.0_f32, color),
                        egui::StrokeKind::Inside,
                    );
                }
            }
        });
}

fn card(
    app: &mut App,
    ui: &mut Ui,
    s: &Snapshot,
    v: &Village,
    width: f32,
) -> (egui::layers::ShapeIdx, egui::Rect, Color32) {
    let tag = v.account.capture.tag();
    let inner = (width - 18.0).max(1.0);
    let ready = slots(s, v, "builders").0 > 0
        || (!v.account.metadata.hide_bb
            && !v.maxed_night_groups.contains("nightBuilders")
            && slots(s, v, "nightBuilders").0 > 0)
        || slots(s, v, "lab").0 > 0
        || (!v.account.metadata.hide_bb
            && !v.maxed_night_groups.contains("starLab")
            && slots(s, v, "starLab").0 > 0)
        || [Tracker::Forge, Tracker::Star, Tracker::Clock]
            .iter()
            .any(|tracker| v.trackers.get(tracker).is_none_or(|&at| at <= s.now));
    let attention = free_color(&s.config);
    let bar = if ready { attention } else { BORDER };
    let shape = ui.painter().add(egui::Shape::Noop);
    let frame = Frame::new()
        .stroke(Stroke::new(1.0_f32, Color32::TRANSPARENT))
        .inner_margin(Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(inner);
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.horizontal(|ui| {
                let show_tag = v.account.metadata.custom_name.is_empty();
                let tag_width = if show_tag {
                    (tag.as_str().len() as f32 * 7.5)
                        .clamp(50.0, 96.0)
                        .min(inner * 0.45)
                } else {
                    0.0
                };
                let width = if show_tag {
                    inner - tag_width - ui.spacing().item_spacing.x
                } else {
                    inner
                };
                let name =
                    egui::Label::new(RichText::new(v.account.display_name()).size(15.0).strong())
                        .wrap()
                        .sense(Sense::click());
                if ui
                    .add_sized([width, 18.0], name)
                    .on_hover_text(v.account.display_name())
                    .clicked()
                {
                    app.dialog = Some(Dialog::Account(tag.clone(), None));
                }
                if show_tag {
                    cell(ui, tag.as_str(), tag_width, 18.0, MUTED, true);
                }
            });
            let free_groups = [("builders", "Const"), ("lab", "Lab"), ("pets", "Masc")]
                .into_iter()
                .filter_map(|(group, label)| {
                    let (free, cap) = slots(s, v, group);
                    (free > 0 && !(group == "pets" && v.account.metadata.hide_pets)).then(|| {
                        if group == "builders" {
                            (format!("{label} {free}/{cap}"), attention)
                        } else {
                            (format!("{label} {free}"), attention)
                        }
                    })
                });
            let count = helpers(s, v);
            let mut badges = free_groups
                .chain((count > 0).then(|| (format!("Ayud {count}"), attention)))
                .peekable();
            if badges.peek().is_some() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for (value, color) in badges {
                        pill(ui, value, color, (65.0, 16.0));
                    }
                });
            }
            activity_block(
                ui,
                RichText::new("Temporizadores").color(MUTED),
                false,
                None,
                &[],
                |ui| {
                    ui.horizontal_top(|ui| {
                        let gap = ui.spacing().item_spacing.x;
                        let width = ((ui.available_width() - 2.0 * gap) / 3.0).max(1.0);
                        for tracker in [Tracker::Forge, Tracker::Star, Tracker::Clock] {
                            ui.allocate_ui_with_layout(
                                egui::vec2(width, 0.0),
                                egui::Layout::top_down(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        RichText::new(tracker_name(tracker))
                                            .size(11.0)
                                            .color(MUTED),
                                    );
                                    timer_control(app, ui, s, v, tracker, width);
                                },
                            );
                        }
                    });
                },
            );
            clan_events(app, ui, s, v, false);
            ui.horizontal(|ui| {
                if ui.small_button("+ Tarea").clicked() {
                    app.dialog = Some(Dialog::Task(tag.clone(), String::new()));
                }
                if let Some(task) = v.account.metadata.tasks.first() {
                    let task =
                        egui::Label::new(RichText::new(task).color(MUTED).size(12.0)).truncate();
                    if ui
                        .small_button("✓")
                        .on_hover_text("Completar tarea")
                        .clicked()
                    {
                        app.send(Command::Edit(tag.clone(), Edit::CompleteTask(0)));
                    }
                    ui.add(task);
                }
            });
            activity_blocks(app, ui, s, v);
        });
    (shape, frame.response.rect, bar)
}

fn timer_control(
    app: &mut App,
    ui: &mut Ui,
    s: &Snapshot,
    v: &Village,
    tracker: Tracker,
    width: f32,
) {
    let tag = v.account.capture.tag();
    let id = ui.make_persistent_id(("tracker-input", tag.as_str(), tracker_name(tracker)));
    if let Some((_, _, text)) = app
        .timer_edit
        .as_mut()
        .filter(|(account, editing, _)| account == tag && *editing == tracker)
    {
        let response = ui.add(
            egui::TextEdit::singleline(text)
                .id(id)
                .desired_width(width)
                .char_limit(if tracker == Tracker::Star { 5 } else { 4 })
                .hint_text("HHMM"),
        );
        let enter = ui.input(|input| input.key_pressed(egui::Key::Enter))
            && (response.has_focus() || response.lost_focus());
        if enter || response.lost_focus() {
            let value = text.trim();
            if enter || !value.is_empty() {
                match quick_timer_for(tracker, s.now, value) {
                    Ok(at) => {
                        app.send(Command::Edit(tag.clone(), Edit::Tracker(tracker, at)));
                    }
                    Err(error) => {
                        let instruction = if tracker == Tracker::Star {
                            "Usa HHMM o HH.MM con un máximo de 23 h 59 min."
                        } else {
                            "Usa HHMM con un máximo de 23 h."
                        };
                        app.notice(format!("{error}. {instruction}"));
                        response.request_focus();
                        return;
                    }
                }
            }
            app.timer_edit = None;
        }
        return;
    }
    let (time, color, ready) = match v.trackers.get(&tracker).filter(|&&at| at > s.now) {
        Some(at) => {
            let remaining = at.0.abs_diff(s.now.0);
            (
                duration_text(remaining),
                card_countdown_color(s, remaining),
                false,
            )
        }
        None => ("Libre".into(), free_color(&s.config), true),
    };
    let mut button = egui::Button::new(RichText::new(time).monospace().size(12.0).color(color))
        .min_size(egui::vec2(width, 19.0));
    if ready {
        button = button
            .fill(color.gamma_multiply(0.16))
            .stroke(Stroke::new(1.0_f32, color));
    }
    let response = ui
        .add(button)
        .on_hover_text("Clic: editar HHMM · Mantener pulsado o Alt + clic: 23 h");
    let (held, consumed) = if app.mobile {
        (response.long_touched(), false)
    } else {
        desktop_timer_hold(&response)
    };
    if held || (!consumed && response.clicked() && ui.input(|input| input.modifiers.alt)) {
        match quick_timer_23h(s.now) {
            Ok(at) => {
                app.send(Command::Edit(tag.clone(), Edit::Tracker(tracker, Some(at))));
            }
            Err(error) => app.notice(error),
        }
    } else if !consumed && response.clicked() {
        app.timer_edit = Some((tag.clone(), tracker, String::new()));
        ui.memory_mut(|memory| memory.request_focus(id));
        ui.ctx().request_repaint();
    }
}

fn desktop_timer_hold(response: &egui::Response) -> (bool, bool) {
    const HOLD_SECONDS: f64 = 0.65;
    let ctx = &response.ctx;
    let id = response.id.with("timer-hold");
    let (down, now, started) = ctx.input(|input| {
        (
            input.pointer.primary_down(),
            input.time,
            input.pointer.press_start_time(),
        )
    });
    if !down {
        let consumed = ctx.data_mut(|data| data.remove_temp::<f64>(id).is_some());
        return (false, consumed);
    }
    let Some(started) = started else {
        return (false, false);
    };
    if !response.is_pointer_button_down_on() || !response.contains_pointer() {
        return (false, false);
    }
    if ctx.data(|data| data.get_temp::<f64>(id)) == Some(started) {
        return (false, true);
    }
    let remaining = HOLD_SECONDS - (now - started);
    if remaining > 0.0 {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(remaining));
        return (false, false);
    }
    ctx.data_mut(|data| data.insert_temp(id, started));
    (true, true)
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum RadarOrder {
    #[default]
    Accounts,
    Upcoming,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum RadarKind {
    #[default]
    All,
    Upgrades,
    Timers,
}

impl RadarKind {
    fn includes(self, item: FinishItem) -> bool {
        match self {
            Self::All => true,
            Self::Upgrades => matches!(item, FinishItem::Upgrade(_)),
            Self::Timers => matches!(item, FinishItem::Tracker(_)),
        }
    }
}

fn radar_option<T: Copy + PartialEq, const N: usize>(
    ui: &mut Ui,
    label: &str,
    value: &mut T,
    options: [(T, &str); N],
) {
    let text = options
        .iter()
        .find(|(option, _)| *option == *value)
        .map_or("", |(_, text)| *text);
    egui::ComboBox::from_label(label)
        .selected_text(text)
        .width(126.0)
        .show_ui(ui, |ui| {
            for (option, name) in options {
                ui.selectable_value(value, option, name);
            }
        });
}

pub fn radar(app: &mut App, ui: &mut Ui, s: &Snapshot) {
    ui.horizontal_wrapped(|ui| {
        radar_option(
            ui,
            "Orden",
            &mut app.radar_order,
            [
                (RadarOrder::Accounts, "Orden de Cuentas"),
                (RadarOrder::Upcoming, "Menor tiempo"),
            ],
        );
        radar_option(
            ui,
            "Tipo",
            &mut app.radar_kind,
            [
                (RadarKind::All, "Todos"),
                (RadarKind::Upgrades, "Mejoras"),
                (RadarKind::Timers, "Forja, Bonus y Reloj"),
            ],
        );
    });
    let mut villages = ordered(s);
    sort_like_accounts(s, &mut villages);
    let kind = app.radar_kind;
    let mut finished: Vec<_> = villages
        .iter()
        .flat_map(|&village| {
            radar_finished(s, village, kind)
                .into_iter()
                .map(move |(item, at)| (village, item, at))
        })
        .collect();
    finished.sort_by_key(|(_, _, at)| std::cmp::Reverse(*at));
    if !finished.is_empty() {
        radar_finish_stack(app, ui, s, &finished);
    }
    let mut villages: Vec<_> = villages
        .into_iter()
        .map(|v| {
            let upcoming = upcoming_items(s, v)
                .filter(|(item, _)| kind.includes(*item))
                .min_by_key(|(_, at)| *at);
            (v, upcoming)
        })
        .collect();
    if app.radar_order == RadarOrder::Upcoming {
        villages.sort_by_key(|(_, next)| next.map_or(UnixMillis(i64::MAX), |(_, at)| at));
    }
    let width = ui.available_width().max(480.0);
    let compact = width < 700.0;
    let gap = ui.spacing().item_spacing.x;
    let usable = width - gap * 5.0 - 18.0;
    let slot_width = if compact {
        42.0
    } else {
        (usable * 0.10).clamp(56.0, 96.0)
    };
    let name_width = (usable * 0.21).clamp(86.0, 210.0);
    let timer_width = usable - name_width - 4.0 * slot_width;
    let row = ((ui.available_height() - 35.0) / villages.len().max(16) as f32
        - ui.spacing().item_spacing.y)
        .clamp(22.0, 30.0);
    egui::ScrollArea::both()
        .id_salt("availability")
        .show(ui, |ui| {
            Frame::new()
                .fill(PANEL)
                .stroke(Stroke::new(1.0_f32, BORDER))
                .corner_radius(5)
                .inner_margin(Margin::symmetric(8, 5))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.allocate_ui_with_layout(
                            egui::vec2(name_width, 22.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.set_min_width(name_width);
                                ui.colored_label(MUTED, "Aldea");
                            },
                        );
                        let labels = if compact {
                            ["Const.", "Lab", "Masc.", "Ayud."]
                        } else {
                            ["Constructores", "Lab", "Mascotas", "Ayudantes"]
                        };
                        for label in labels {
                            cell(ui, label, slot_width, 22.0, MUTED, false);
                        }
                        cell(
                            ui,
                            if compact {
                                "Próximo"
                            } else {
                                "Próximo en terminar"
                            },
                            timer_width,
                            22.0,
                            MUTED,
                            false,
                        );
                    });
                    for (index, (v, next)) in villages.into_iter().enumerate() {
                        let fill = if index % 2 == 0 {
                            Color32::from_rgb(28, 39, 46)
                        } else {
                            PANEL
                        };
                        Frame::new().fill(fill).corner_radius(3).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                radar_account(app, ui, v, name_width, row);
                                for group in ["builders", "lab", "pets"] {
                                    if visible_group(s, v, group) {
                                        let (free, capacity) = slots(s, v, group);
                                        pill(
                                            ui,
                                            format!("{free}/{capacity}"),
                                            slot_color(s, v, group, free),
                                            (slot_width, row),
                                        );
                                    } else {
                                        cell(ui, "—", slot_width, row, MUTED, false);
                                    }
                                }
                                let count = helpers(s, v);
                                pill(
                                    ui,
                                    count.to_string(),
                                    helper_color(s, v, count),
                                    (slot_width, row),
                                );
                                radar_timer(ui, s, (timer_width, row), next, false);
                            })
                        });
                    }
                });
        });
}

fn radar_account(app: &mut App, ui: &mut Ui, village: &Village, width: f32, height: f32) {
    ui.allocate_ui_with_layout(
        egui::vec2(width, height),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_width(width);
            let name = village.account.display_name();
            let label = egui::Label::new(RichText::new(name).strong())
                .truncate()
                .sense(Sense::click());
            if ui.add(label).on_hover_text(name).clicked() {
                app.dialog = Some(Dialog::Account(village.account.capture.tag().clone(), None));
            }
        },
    );
}

fn radar_finish_stack(
    app: &mut App,
    ui: &mut Ui,
    s: &Snapshot,
    finished: &[(&Village, FinishItem, UnixMillis)],
) {
    let max_height = (ui.available_height() * 0.28).clamp(56.0, 155.0);
    Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(5)
        .inner_margin(Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new("Vencimientos").strong().color(MUTED));
            egui::ScrollArea::vertical()
                .id_salt("radar-finished")
                .max_height(max_height)
                .show_rows(ui, 22.0, finished.len(), |ui, indices| {
                    for index in indices {
                        let (village, item, at) = finished[index];
                        ui.horizontal(|ui| {
                            let width = (ui.available_width() * 0.31).clamp(88.0, 210.0);
                            radar_account(app, ui, village, width, 22.0);
                            radar_timer(
                                ui,
                                s,
                                (ui.available_width(), 22.0),
                                Some((item, at)),
                                true,
                            );
                        });
                    }
                });
        });
    ui.add_space(5.0);
}

fn radar_timer(
    ui: &mut Ui,
    s: &Snapshot,
    size: (f32, f32),
    entry: Option<(FinishItem, UnixMillis)>,
    expired: bool,
) {
    ui.allocate_ui_with_layout(
        egui::vec2(size.0, size.1),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_width(size.0);
            let Some((item, deadline)) = entry else {
                ui.colored_label(MUTED, "—");
                return;
            };
            let (time, color) = if !expired {
                (
                    duration_text(deadline.0.abs_diff(s.now.0)),
                    if soon(s, deadline) {
                        semantic(s, AMBER)
                    } else {
                        INK
                    },
                )
            } else {
                (
                    format!("Hace {}", duration_text(deadline.0.abs_diff(s.now.0))),
                    free_color(&s.config),
                )
            };
            ui.label(RichText::new(time).monospace().size(11.0).color(color));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = item.label(s);
                ui.add(egui::Label::new(RichText::new(&label).color(color)).truncate())
                    .on_hover_text(label);
            });
        },
    );
}

fn radar_finished(s: &Snapshot, v: &Village, kind: RadarKind) -> Vec<(FinishItem, UnixMillis)> {
    let mut finished = Vec::new();
    if kind != RadarKind::Timers {
        for group in
            v.account.metadata.completed_slots.keys().filter(|group| {
                visible_group(s, v, group) && !v.maxed_night_groups.contains(*group)
            })
        {
            finished.extend(
                available_completions(s, v, group, slots(s, v, group).0).filter_map(
                    |(completion, _)| {
                        Some((
                            FinishItem::Upgrade(*completion.id.path.last()?),
                            completion.estimated_at,
                        ))
                    },
                ),
            );
        }
    }
    if kind != RadarKind::Upgrades {
        finished.extend(
            v.trackers
                .iter()
                .filter(|(_, at)| **at <= s.now)
                .map(|(&tracker, &at)| (FinishItem::Tracker(tracker), at)),
        );
    }
    finished
}

fn pill(ui: &mut Ui, value: String, color: Color32, size: (f32, f32)) {
    let border = color.gamma_multiply(0.30);
    Frame::new()
        .fill(border)
        .corner_radius(3)
        .inner_margin(Margin::symmetric(3, 1))
        .show(ui, |ui| {
            let label = egui::Label::new(RichText::new(value).monospace().color(color).size(10.5))
                .truncate();
            let (width, height) = size;
            ui.add_sized([(width - 6.0).max(6.0), (height - 2.0).max(8.0)], label);
        });
}

fn semantic(s: &Snapshot, role: Color32) -> Color32 {
    let value = if role == GREEN {
        &s.config.colors.action
    } else {
        &s.config.colors.imminent
    };
    hex_color(value).unwrap_or(role)
}

fn soon(s: &Snapshot, at: UnixMillis) -> bool {
    let minutes = s.config.warning_minutes.iter().copied().max().unwrap_or(15);
    at > s.now && at.0.abs_diff(s.now.0) <= u64::from(minutes) * 60_000
}

fn slot_color(s: &Snapshot, v: &Village, group: &str, free: u64) -> Color32 {
    if free > 0 {
        semantic(s, GREEN)
    } else if active(s, v).any(|u| u.id.group == group && soon(s, u.finish)) {
        semantic(s, AMBER)
    } else {
        MUTED
    }
}

fn slots(s: &Snapshot, v: &Village, name: &str) -> (u64, u64) {
    let cap = s.rules.groups.get(name).map_or(0, |group| group.capacity);
    (available_slots(&v.upgrades, name, cap, s.now), cap)
}

fn helpers(s: &Snapshot, v: &Village) -> usize {
    v.helpers
        .iter()
        .filter(|(id, clock)| v.helper_status(**id, **clock, &s.rules, s.now) == HelperStatus::Free)
        .count()
}

fn helper_color(s: &Snapshot, v: &Village, count: usize) -> Color32 {
    if count > 0 {
        semantic(s, GREEN)
    } else if s.alerts.iter().any(|alert| {
        alert.target.source == AlertSource::Helper
            && &alert.target.account == v.account.capture.tag()
            && soon(s, alert.target.due)
    }) {
        semantic(s, AMBER)
    } else {
        MUTED
    }
}

fn boosted(s: &Snapshot, u: &Upgrade) -> bool {
    let p = u.projection;
    let elapsed = p.elapsed(s.now);
    p.potion.remaining(elapsed) > 0
        || p.snack.remaining(elapsed) > 0
        || matches!(p.helper.status(elapsed, false), HelperStatus::Working(_))
}

#[derive(Clone, Copy)]
enum FinishItem {
    Upgrade(GameId),
    Tracker(Tracker),
}

impl FinishItem {
    fn label(self, s: &Snapshot) -> String {
        match self {
            Self::Upgrade(id) => display_name(&s.catalog, id),
            Self::Tracker(tracker) => tracker_name(tracker).into(),
        }
    }
}

fn next(s: &Snapshot, v: &Village) -> Option<(FinishItem, UnixMillis)> {
    upcoming_items(s, v).min_by_key(|(_, at)| *at)
}

fn upcoming_items<'a>(
    s: &'a Snapshot,
    v: &'a Village,
) -> impl Iterator<Item = (FinishItem, UnixMillis)> + 'a {
    let upgrade =
        active(s, v).filter_map(|u| Some((FinishItem::Upgrade(*u.id.path.last()?), u.finish)));
    let tracker = v
        .trackers
        .iter()
        .filter(|(_, at)| **at > s.now)
        .map(|(&tracker, &at)| (FinishItem::Tracker(tracker), at));
    upgrade.chain(tracker)
}

fn visible_group(s: &Snapshot, v: &Village, group: &str) -> bool {
    !(v.account.metadata.hide_pets && group == "pets"
        || v.account.metadata.hide_bb
            && s.rules
                .groups
                .get(group)
                .is_some_and(|rule| rule.night_village))
}

pub fn active<'a>(s: &'a Snapshot, v: &'a Village) -> impl Iterator<Item = &'a Upgrade> {
    v.upgrades
        .iter()
        .filter(|u| u.finish > s.now && visible_group(s, v, &u.id.group))
}

pub fn sorted_active<'a>(s: &'a Snapshot, v: &'a Village) -> Vec<&'a Upgrade> {
    let mut upgrades: Vec<_> = active(s, v).collect();
    upgrades.sort_by_key(|upgrade| upgrade.finish);
    upgrades
}

pub fn activity_blocks(app: &mut App, ui: &mut Ui, s: &Snapshot, v: &Village) {
    let mut groups = std::collections::BTreeMap::<&str, Vec<&Upgrade>>::new();
    for upgrade in sorted_active(s, v) {
        groups.entry(&upgrade.id.group).or_default().push(upgrade);
    }

    let elapsed = s
        .now
        .0
        .saturating_sub(v.account.capture.captured_at().0)
        .max(0) as u64;
    for (group, boosts) in &v.group_boosts {
        if boosts.iter().any(|boost| boost.remaining(elapsed) > 0) {
            groups.entry(group).or_default();
        }
    }

    for (group, title) in [
        ("builders", "Constructores"),
        ("lab", "Laboratorio"),
        ("pets", "Mascotas"),
    ] {
        let upgrades = groups.remove(group).unwrap_or_default();
        if group == "pets" && v.account.metadata.hide_pets {
            continue;
        }
        if group != "builders" {
            ui.add_space(6.0);
        }
        upgrade_block(app, ui, s, v, (group, title), &upgrades);
    }
    ui.add_space(6.0);
    activity_block(
        ui,
        RichText::new("Ayudantes").color(text_color(&s.config, CARD_HELPERS_COLOR_KEY)),
        v.helpers.is_empty(),
        (helpers(s, v) > 0).then(|| free_color(&s.config)),
        &[],
        |ui| {
            for (&id, &clock) in &v.helpers {
                let (state, color) = match v.helper_status(id, clock, &s.rules, s.now) {
                    HelperStatus::Free => ("Libre".into(), free_color(&s.config)),
                    HelperStatus::Working(ms) | HelperStatus::Resting(ms) => {
                        (duration_text(ms), card_countdown_color(s, ms))
                    }
                };
                activity_row(ui, state, color, |ui| {
                    improvement_name(app, ui, s, id, 1, true, INK);
                });
            }
        },
    );
    let (day, mut night): (
        std::collections::BTreeMap<_, _>,
        std::collections::BTreeMap<_, _>,
    ) = groups.into_iter().partition(|(key, _)| {
        !s.rules
            .groups
            .get(*key)
            .is_some_and(|rule| rule.night_village)
    });
    for (title, upgrades) in day {
        upgrade_block(app, ui, s, v, (title, title), &upgrades);
    }
    if !v.account.metadata.hide_bb {
        activity_block(
            ui,
            RichText::new("Aldea nocturna").color(MUTED),
            false,
            None,
            &[],
            |ui| {
                for (group, title) in [
                    ("nightBuilders", "Constructores"),
                    ("starLab", "Laboratorio"),
                ] {
                    let upgrades = night.remove(group).unwrap_or_default();
                    upgrade_block(app, ui, s, v, (group, title), &upgrades);
                }
                for (title, upgrades) in night {
                    upgrade_block(app, ui, s, v, (title, title), &upgrades);
                }
            },
        );
    }
}

fn upgrade_block(
    app: &mut App,
    ui: &mut Ui,
    s: &Snapshot,
    v: &Village,
    (group, title): (&str, &str),
    upgrades: &[&Upgrade],
) {
    let maxed = upgrades.is_empty() && v.maxed_night_groups.contains(group);
    let free = if !maxed
        && matches!(
            group,
            "builders" | "lab" | "pets" | "nightBuilders" | "starLab"
        ) {
        slots(s, v, group).0
    } else {
        0
    };
    let elapsed = s
        .now
        .0
        .saturating_sub(v.account.capture.captured_at().0)
        .max(0) as u64;
    let boosts = v.group_boosts.get(group).copied().unwrap_or_default();
    let badges = if upgrades.is_empty() {
        boost_badges(s, group, boosts, elapsed, 0)
    } else {
        Vec::new()
    };
    let empty = upgrades.is_empty() && free == 0 && !maxed && badges.is_empty();
    let heading_color = match group {
        "builders" | "nightBuilders" => text_color(&s.config, CARD_BUILDERS_COLOR_KEY),
        "lab" | "starLab" => text_color(&s.config, CARD_LAB_COLOR_KEY),
        "pets" => text_color(&s.config, CARD_PETS_COLOR_KEY),
        _ => MUTED,
    };
    activity_block(
        ui,
        RichText::new(title).color(heading_color),
        empty,
        (free > 0).then(|| free_color(&s.config)),
        &badges,
        |ui| {
            if maxed {
                ui.label(RichText::new("Nada por mejorar").size(12.0).color(MUTED));
            }
            if free > 0 {
                available_upgrade_rows(ui, s, v, group, free);
            }
            for upgrade in upgrades {
                upgrade_row(app, ui, s, upgrade);
            }
        },
    );
}

fn available_completions<'a>(
    s: &Snapshot,
    v: &'a Village,
    group: &str,
    mut free: u64,
) -> impl Iterator<Item = (&'a Completion, u64)> {
    let now = s.now;
    v.account
        .metadata
        .completed_slots
        .get(group)
        .into_iter()
        .flatten()
        .rev()
        .filter(move |entry| entry.estimated_at <= now)
        .map_while(move |entry| {
            let count = entry.count.min(free);
            free -= count;
            (count > 0).then_some((entry, count))
        })
}

fn available_upgrade_rows(ui: &mut Ui, s: &Snapshot, v: &Village, group: &str, free: u64) {
    let color = free_color(&s.config);
    let mut unknown = free;
    let mut show = |time, count| {
        let label = if count > 1 {
            format!("Libre ×{count}")
        } else {
            "Libre".into()
        };
        activity_row(ui, time, color, |ui| {
            ui.label(RichText::new(label).size(12.0).color(color));
        });
    };
    for (entry, count) in available_completions(s, v, group, free) {
        unknown -= count;
        show(duration_text(s.now.0.abs_diff(entry.estimated_at.0)), count);
    }
    if unknown > 0 {
        show("—".into(), unknown);
    }
}

fn activity_block(
    ui: &mut Ui,
    title: RichText,
    empty: bool,
    highlight: Option<Color32>,
    badges: &[BoostBadge],
    rows: impl FnOnce(&mut Ui),
) {
    let stroke = Stroke::new(1.0_f32, highlight.unwrap_or(Color32::TRANSPARENT));
    let width = (ui.available_width() - 12.0 - 2.0 * stroke.width).max(1.0);
    Frame::new()
        .fill(BG)
        .stroke(stroke)
        .inner_margin(Margin::symmetric(6, 2))
        .corner_radius(4)
        .show(ui, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.horizontal(|ui| {
                ui.label(title.size(11.0).strong());
                for badge in badges {
                    let timer = badge.timer(ui, false);
                    let (rect, _) = ui.allocate_exact_size(
                        egui::vec2(BoostBadge::width(&timer), BADGE_SIZE),
                        Sense::hover(),
                    );
                    badge.paint(ui, rect, timer);
                }
                if empty {
                    ui.label(RichText::new("—").size(11.0).color(MUTED));
                }
            });
            rows(ui);
        });
}

pub(super) fn activity_row(ui: &mut Ui, time: String, color: Color32, name: impl FnOnce(&mut Ui)) {
    activity_row_with_badges(ui, time, color, &[], name);
}

fn activity_row_with_badges(
    ui: &mut Ui,
    time: String,
    color: Color32,
    badges: &[BoostBadge],
    name: impl FnOnce(&mut Ui),
) {
    let clock = ui
        .painter()
        .layout_no_wrap(time, egui::FontId::monospace(12.0), color);
    let width = ui.available_width();
    let gap = ui.spacing().item_spacing.x;
    let mut timers: Vec<_> = badges.iter().map(|badge| badge.timer(ui, false)).collect();
    let timers_width = |timers: &[std::sync::Arc<egui::Galley>]| {
        timers
            .iter()
            .map(|timer| BoostBadge::width(timer) + 3.0)
            .sum::<f32>()
    };
    if badges.len() > 1 && width - clock.size().x - timers_width(&timers) < 90.0 {
        timers = badges.iter().map(|badge| badge.timer(ui, true)).collect();
    }
    let boosts_width = timers_width(&timers);
    let name_width = (width - clock.size().x - gap - boosts_width).max(1.0);
    let row = ui
        .allocate_ui_with_layout(
            egui::vec2(width, 16.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(name_width, 16.0),
                    egui::Layout::top_down(egui::Align::Min),
                    name,
                );
            },
        )
        .response
        .rect;
    let pos = egui::pos2(row.left() + width - clock.size().x, row.top());
    ui.painter().galley(pos, clock, color);
    let mut x = pos.x - 3.0 - boosts_width;
    for (badge, timer) in badges.iter().zip(timers) {
        let width = BoostBadge::width(&timer);
        let rect =
            egui::Rect::from_min_size(egui::pos2(x, row.top()), egui::vec2(width, BADGE_SIZE));
        badge.paint(ui, rect, timer);
        x += width + 3.0;
    }
}

pub fn tracker_name(tracker: Tracker) -> &'static str {
    match tracker {
        Tracker::Forge => "Forja",
        Tracker::Star => "Bonus",
        Tracker::Clock => "Reloj",
    }
}

pub fn name(app: &mut App, ui: &mut Ui, s: &Snapshot, id: GameId) {
    improvement_name(app, ui, s, id, 1, false, INK);
}

fn improvement_name(
    app: &mut App,
    ui: &mut Ui,
    s: &Snapshot,
    id: GameId,
    count: u64,
    wrap: bool,
    color: Color32,
) {
    let name = display_name(&s.catalog, id);
    let text = if count > 1 {
        format!("×{count} {name}")
    } else {
        name
    };
    let known = s.catalog.contains_key(&id);
    let label =
        egui::Label::new(
            RichText::new(&text)
                .size(12.0)
                .color(if known { color } else { AMBER }),
        )
        .sense(Sense::click());
    let response = ui.add(if wrap { label.wrap() } else { label.truncate() });
    let action = if known { "Copiar ID" } else { "Nombrar ID" };
    if response
        .on_hover_text(format!("{text} · {action}"))
        .clicked()
    {
        if known {
            app.send(Command::Copy(id.0.to_string()));
        } else {
            app.dialog = Some(Dialog::Name {
                id,
                value: String::new(),
            });
        }
    }
}

const BADGE_SIZE: f32 = 14.0;

struct BoostBadge {
    label: &'static str,
    initial: &'static str,
    remaining: u64,
    color: Color32,
}

impl BoostBadge {
    fn timer(&self, ui: &Ui, compact: bool) -> std::sync::Arc<egui::Galley> {
        let mut duration = duration_text(self.remaining);
        if let Some(separator) = duration.find(' ').filter(|_| compact) {
            duration.truncate(separator);
        }
        ui.painter()
            .layout_no_wrap(duration, egui::FontId::monospace(9.0), self.color)
    }

    fn width(timer: &egui::Galley) -> f32 {
        BADGE_SIZE + 2.0 + timer.size().x
    }

    fn paint(&self, ui: &Ui, rect: egui::Rect, timer: std::sync::Arc<egui::Galley>) {
        let center = egui::pos2(rect.left() + BADGE_SIZE / 2.0, rect.center().y);
        ui.painter().text(
            center,
            egui::Align2::CENTER_CENTER,
            self.initial,
            egui::FontId::monospace(9.0),
            self.color,
        );
        let time_pos = egui::pos2(
            rect.left() + BADGE_SIZE + 2.0,
            center.y - timer.size().y / 2.0,
        );
        ui.painter().galley(time_pos, timer, self.color);
        let id = ui.next_auto_id().with(("boost", self.initial));
        ui.interact(rect, id, Sense::hover())
            .on_hover_text_at_pointer(format!(
                "{} · {}",
                self.label,
                duration_text(self.remaining)
            ));
    }
}

fn boost_badges(
    s: &Snapshot,
    group: &str,
    [potion, snack]: [Boost; 2],
    elapsed: u64,
    helper_remaining: u64,
) -> Vec<BoostBadge> {
    let potion_name = match group {
        "lab" => ("Pócima de investigación", "P"),
        "builders" => ("Pócima de constructor", "P"),
        "pets" => ("Pócima de mascotas", "P"),
        _ if s
            .rules
            .groups
            .get(group)
            .is_some_and(|rule| rule.night_village) =>
        {
            ("Torre del Reloj", "T")
        }
        _ => ("Pócima", "P"),
    };
    let effects = [
        (("Ayudante", "A"), helper_remaining),
        (potion_name, potion.remaining(elapsed)),
        (("Comida", "C"), snack.remaining(elapsed)),
    ];
    let color = hex_color(&s.config.colors.accelerated).unwrap_or(GREEN);
    effects
        .into_iter()
        .filter_map(|((label, initial), remaining)| {
            (remaining > 0).then_some(BoostBadge {
                label,
                initial,
                remaining,
                color,
            })
        })
        .collect()
}

fn upgrade_row(app: &mut App, ui: &mut Ui, s: &Snapshot, u: &Upgrade) {
    let remaining = u.finish.0.abs_diff(s.now.0);
    let time = duration_text(remaining);
    let color = card_countdown_color(s, remaining);
    let progress_color = if !card_due_soon(s, remaining) && boosted(s, u) {
        hex_color(&s.config.colors.accelerated).unwrap_or(color)
    } else {
        color
    };
    let elapsed = u.projection.elapsed(s.now);
    let progress = u.projection.work(elapsed) as f32 / u.projection.nominal_ms.max(1) as f32;
    let helper = match u.projection.helper.status(elapsed, false) {
        HelperStatus::Working(ms) => ms,
        _ => 0,
    };
    let badges = boost_badges(
        s,
        &u.id.group,
        [u.projection.potion, u.projection.snack],
        elapsed,
        helper,
    );
    activity_row_with_badges(ui, time, color, &badges, |ui| {
        if let Some(&id) = u.id.path.last() {
            improvement_name(
                app,
                ui,
                s,
                id,
                u.count,
                true,
                text_color(&s.config, CARD_UPGRADE_COLOR_KEY),
            );
        }
    });
    let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 3.0), Sense::hover());
    ui.painter().rect_filled(bar, 1, BORDER);
    let mut fill = bar;
    fill.max.x = fill.left() + bar.width() * progress.clamp(0.0, 1.0);
    ui.painter().rect_filled(fill, 1, progress_color);
}
