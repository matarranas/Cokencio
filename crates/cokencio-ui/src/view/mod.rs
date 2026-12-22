mod board;
mod sheets;

use crate::runtime::{Channel, Command, Notice, Snapshot};
use cokencio_domain::{GameId, Tag, Tracker};
use cokencio_storage::drive::Status;
use eframe::egui::{self, Color32, Context, Frame, Key, Margin, RichText, Ui, ViewportCommand};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

const BG: Color32 = Color32::from_rgb(15, 21, 25);
const PANEL: Color32 = Color32::from_rgb(23, 31, 37);
const BORDER: Color32 = Color32::from_rgb(42, 55, 64);
const INK: Color32 = Color32::from_rgb(230, 239, 240);
const MUTED: Color32 = Color32::from_rgb(155, 172, 183);
const GREEN: Color32 = Color32::from_rgb(107, 221, 163);
const AMBER: Color32 = Color32::from_rgb(247, 201, 107);

const TEXT_SIZE_KEY: &str = "textSizePercent";
const TEXT_SIZE_RANGE: std::ops::RangeInclusive<u64> = 80..=140;

fn text_size_percent(config: &cokencio_storage::Config) -> u64 {
    config
        .extra
        .get(TEXT_SIZE_KEY)
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(100)
        .clamp(*TEXT_SIZE_RANGE.start(), *TEXT_SIZE_RANGE.end())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Accounts,
    Radar,
    Inventory,
    Catalog,
    Audit,
    Settings,
}

const TABS: [(Page, &str); 6] = [
    (Page::Accounts, "Cuentas"),
    (Page::Radar, "Radar"),
    (Page::Inventory, "Inventario"),
    (Page::Catalog, "Catálogo"),
    (Page::Audit, "Auditoría"),
    (Page::Settings, "Ajustes"),
];

const HIDDEN_TABS_KEY: &str = "hiddenTabs";

impl Page {
    fn visibility_key(self) -> Option<&'static str> {
        match self {
            Self::Radar => Some("radar"),
            Self::Inventory => Some("inventory"),
            Self::Catalog => Some("catalog"),
            Self::Audit => Some("audit"),
            Self::Accounts | Self::Settings => None,
        }
    }

    fn visible(self, config: &cokencio_storage::Config) -> bool {
        !self.visibility_key().is_some_and(|key| {
            config
                .extra
                .get(HIDDEN_TABS_KEY)
                .and_then(serde_json::Value::as_array)
                .is_some_and(|hidden| hidden.iter().any(|value| value.as_str() == Some(key)))
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileKind {
    Capture,
    Backup,
    Legacy,
    Catalog,
    Export,
    OAuth,
}

enum Dialog {
    Capture {
        text: String,
        focus: bool,
        request: bool,
        deadline: Option<Instant>,
    },
    File {
        path: String,
        kind: FileKind,
    },
    Name {
        id: GameId,
        value: String,
    },
    Account(Tag, Option<[String; 3]>),
    Task(Tag, String),
    Inventory {
        tag: Tag,
        category: String,
        id: String,
        from: String,
        to: String,
        quantity: String,
        manual: bool,
    },
    Maintenance {
        start: String,
        end: String,
    },
}

pub struct App {
    channel: Channel,
    real_channel: Option<Channel>,
    scenario: crate::scenario::Options,
    alert_search: String,
    page: Page,
    dialog: Option<Dialog>,
    timer_edit: Option<(Tag, Tracker, String)>,
    errors: Vec<String>,
    status: Option<(Instant, String)>,
    mobile: bool,
    native: Option<Desktop>,
    selected: Option<Tag>,
    search: String,
    catalog_group: Option<String>,
    preferences: Option<sheets::Preferences>,
    radar_order: board::RadarOrder,
    radar_kind: board::RadarKind,
    alert_history: bool,
    show_scheduled_alerts: bool,
    selected_alerts: std::collections::BTreeSet<cokencio_domain::AlertHistoryKey>,
    alert_filter: std::collections::BTreeSet<sheets::AlertKind>,
}

struct Desktop {
    restore: mpsc::Receiver<()>,
    events: Box<dyn FnMut() -> WindowAction>,
    quitting: bool,
    hidden: bool,
    hide_to_tray: bool,
}

#[derive(Default)]
pub struct WindowAction {
    pub show: bool,
    pub quit: bool,
}

impl App {
    pub fn new(ctx: &Context, channel: Channel, mobile: bool) -> Self {
        let mut style = (*ctx.style()).clone();
        style.visuals = egui::Visuals::dark();
        style.visuals.panel_fill = BG;
        style.visuals.window_fill = PANEL;
        style.visuals.override_text_color = Some(INK);
        style.visuals.selection.bg_fill = Color32::from_rgb(43, 94, 76);
        style.visuals.widgets.inactive.bg_fill = Color32::from_rgb(32, 43, 51);
        style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(47, 63, 72);
        style.visuals.widgets.active.bg_fill = Color32::from_rgb(47, 76, 69);
        style.spacing.item_spacing = egui::vec2(7.0, 5.0);
        style.spacing.button_padding = egui::vec2(7.0, 3.0);
        style.spacing.interact_size.y = if mobile { 32.0 } else { 23.0 };
        ctx.set_style(style);
        Self {
            channel,
            real_channel: None,
            scenario: Default::default(),
            alert_search: String::new(),
            page: Page::Accounts,
            dialog: None,
            timer_edit: None,
            errors: Vec::new(),
            status: None,
            mobile,
            native: None,
            selected: None,
            search: String::new(),
            catalog_group: None,
            preferences: None,
            radar_order: Default::default(),
            radar_kind: Default::default(),
            alert_history: false,
            show_scheduled_alerts: false,
            selected_alerts: Default::default(),
            alert_filter: sheets::AlertKind::ALL.into_iter().collect(),
        }
    }

    #[cfg(any(target_os = "linux", target_os = "windows"))]
    pub fn desktop(
        &mut self,
        restore: mpsc::Receiver<()>,
        events: impl FnMut() -> WindowAction + 'static,
        hide_to_tray: bool,
    ) {
        self.native = Some(Desktop {
            restore,
            events: Box::new(events),
            quitting: false,
            hidden: false,
            hide_to_tray,
        });
    }

    pub fn notice(&mut self, error: impl ToString) {
        let error = error.to_string();
        self.errors.retain(|entry| entry != &error);
        self.errors.push(error);
    }

    fn send(&mut self, command: Command) -> bool {
        match self.channel.commands.try_send(command) {
            Ok(()) => true,
            Err(error) => {
                self.notice(format!("No se pudo enviar la operación: {error}"));
                false
            }
        }
    }

    fn go(&mut self, page: Page) {
        if self.page != page {
            self.page = page;
            self.timer_edit = None;
            self.search.clear();
            self.preferences = None;
        }
    }

    fn exit_lab(&mut self) {
        if let Some(real) = self.real_channel.take() {
            self.channel = real;
            self.send(Command::ResumeLiveAudio);
            self.reset_profile_view();
            self.go(Page::Accounts);
        }
    }

    fn reset_profile_view(&mut self) {
        self.dialog = None;
        self.timer_edit = None;
        self.preferences = None;
        self.selected = None;
        self.selected_alerts.clear();
        self.alert_search.clear();
        self.alert_history = false;
        self.show_scheduled_alerts = false;
        self.errors.clear();
        self.status = None;
    }

    fn receive(&mut self, ctx: &Context) {
        while let Ok(notice) = self.channel.notices.try_recv() {
            match notice {
                Notice::Error(error) => self.notice(error),
                Notice::Info(text) => self.status = Some((Instant::now(), text)),
                Notice::ClipboardText(pasted) => {
                    if let Some(Dialog::Capture {
                        text,
                        focus,
                        deadline,
                        ..
                    }) = &mut self.dialog
                    {
                        *text = pasted;
                        *focus = true;
                        *deadline = None;
                    }
                }
                Notice::LabOpened(channel) => {
                    self.real_channel = Some(std::mem::replace(&mut self.channel, channel));
                    self.reset_profile_view();
                    self.go(Page::Accounts);
                    self.alert_history = true;
                    self.show_scheduled_alerts = true;
                }
                Notice::Imported(text) => {
                    self.status = Some((Instant::now(), text));
                    self.dialog = None;
                    if !matches!(self.page, Page::Accounts | Page::Radar) {
                        self.go(Page::Accounts);
                    }
                }
            }
            ctx.request_repaint();
        }
        if self
            .status
            .as_ref()
            .is_some_and(|(since, _)| since.elapsed() >= Duration::from_secs(4))
        {
            self.status = None;
        }
    }

    fn lifecycle(&mut self, ctx: &Context) {
        let Some(native) = &mut self.native else {
            return;
        };
        let action = (native.events)();
        if action.quit || ctx.input(|i| i.modifiers.ctrl && i.key_pressed(Key::Q)) {
            native.quitting = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
        } else if !native.quitting {
            let (closing, minimized) = ctx.input(|i| {
                let viewport = i.viewport();
                (viewport.close_requested(), viewport.minimized == Some(true))
            });
            if closing {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
            let restore = native.restore.try_recv().is_ok();
            if action.show || restore {
                native.hidden = false;
                ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            } else if !native.hidden
                && native.hide_to_tray
                && (closing || cfg!(target_os = "windows") && minimized)
            {
                native.hidden = true;
                ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            } else if closing && !native.hide_to_tray {
                ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
            }
        }
    }

    fn open_capture(&mut self) {
        self.dialog = Some(Dialog::Capture {
            text: String::new(),
            focus: true,
            request: true,
            deadline: None,
        });
    }

    fn bar(&mut self, ctx: &Context, snapshot: Option<&Snapshot>) {
        egui::TopBottomPanel::top("topbar")
            .frame(
                Frame::new()
                    .fill(PANEL)
                    .inner_margin(Margin::symmetric(11, 7)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::horizontal()
                    .id_salt("tabs")
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let lab = self.real_channel.is_some();
                            if lab {
                                ui.colored_label(AMBER, "Modo de pruebas");
                                if ui.button("Volver a cuentas reales").clicked() {
                                    self.exit_lab();
                                    ctx.request_repaint();
                                    return;
                                }
                            }
                            for (page, title) in TABS {
                                if (lab && !matches!(page, Page::Accounts | Page::Radar))
                                    || snapshot.is_some_and(|s| !page.visible(&s.config))
                                {
                                    continue;
                                }
                                if ui.selectable_label(page == self.page, title).clicked() {
                                    self.go(page);
                                }
                            }
                            if self.page == Page::Accounts {
                                let unread = snapshot.map_or(0, |s| s.unread);
                                let label = if unread > 0 {
                                    format!("Historial {unread}")
                                } else {
                                    "Historial".into()
                                };
                                if ui.selectable_label(self.alert_history, label).clicked() {
                                    self.alert_history = !self.alert_history;
                                    if self.alert_history {
                                        self.send(Command::ReadNotifications);
                                    }
                                }
                            }
                            if lab {
                                return;
                            }
                            ui.separator();
                            let hide_paste = snapshot.is_some_and(|s| {
                                s.config.auto_listen && s.config.smart_paste && s.clipboard_ready
                            });
                            if !hide_paste && ui.button("Pegar").clicked() {
                                self.open_capture();
                            }
                            if snapshot.is_some_and(|state| state.importing) {
                                ui.add(egui::Spinner::new().size(13.0));
                            }
                            let (label, color) =
                                drive(snapshot.map_or(Status::Offline, |s| s.drive));
                            if ui.button(RichText::new(label).color(color)).clicked() {
                                self.go(Page::Settings);
                                if let Some(s) = snapshot {
                                    sheets::open_drive_settings(self, &s.config);
                                }
                            }
                        })
                    });
            });
    }

    fn banner(&mut self, ctx: &Context) {
        if let Some(error) = self.errors.last() {
            let mut dismiss = false;
            egui::TopBottomPanel::top("errors")
                .frame(
                    Frame::new()
                        .fill(Color32::from_rgb(110, 28, 39))
                        .inner_margin(Margin::symmetric(11, 5)),
                )
                .show(ctx, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        dismiss = ui
                            .small_button(if self.errors.len() == 1 {
                                "Cerrar"
                            } else {
                                "Siguiente"
                            })
                            .clicked();
                        ui.label(error);
                    });
                });
            if dismiss {
                self.errors.pop();
            }
        }
    }

    fn render(&mut self, ctx: &Context) {
        ctx.request_repaint_after(Duration::from_secs(1));
        self.lifecycle(ctx);
        self.receive(ctx);
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.dialog = None;
            self.timer_edit = None;
        }
        if self.real_channel.is_none() && ctx.input(|i| i.modifiers.alt && i.key_pressed(Key::E)) {
            self.send(Command::ExportHeroes);
        }
        let snapshot = self.channel.snapshots.borrow_and_update().clone();
        if let Some(s) = &snapshot {
            ctx.set_zoom_factor(text_size_percent(&s.config) as f32 / 100.0);
            if !self.page.visible(&s.config) {
                self.go(Page::Accounts);
            }
        }
        self.bar(ctx, snapshot.as_deref());
        self.banner(ctx);
        if let Some((_, text)) = &self.status {
            egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
                ui.colored_label(GREEN, text);
            });
        }
        if self.page == Page::Accounts && self.alert_history {
            if let Some(s) = &snapshot {
                let width = ctx.screen_rect().width();
                egui::SidePanel::right("account-alert-history")
                    .default_width((width * 0.35).clamp(220.0, 360.0))
                    .width_range(220.0..=(width * 0.85).max(220.0))
                    .resizable(true)
                    .show(ctx, |ui| {
                        ui.set_min_width(ui.available_width());
                        sheets::alert_history(self, ui, s);
                    });
            }
        }
        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG).inner_margin(Margin::same(11)))
            .show(ctx, |ui| {
                if let Some(s) = &snapshot {
                    match self.page {
                        Page::Accounts => board::accounts(self, ui, s),
                        Page::Radar => board::radar(self, ui, s),
                        _ => sheets::page(self, ui, s),
                    }
                } else if self.errors.is_empty() {
                    ui.spinner();
                }
            });
        if let Some(s) = &snapshot {
            sheets::dialog(self, ctx, s);
        }
        if let Some(path) = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .find_map(|file| file.path.clone())
        }) {
            self.send(Command::ImportFile(path));
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.render(ctx);
    }
}

fn drive(status: Status) -> (&'static str, Color32) {
    match status {
        Status::Offline => ("Drive · Sin conexión", MUTED),
        Status::Pendiente => ("Drive · Pendiente", AMBER),
        Status::Conectada => ("Drive · Conectado", GREEN),
        Status::Conectando | Status::Sincronizando => ("Drive · Sincronizando", AMBER),
        Status::ErrorPermisos => ("Drive · Reconectar", AMBER),
    }
}

fn hex_color(text: &str) -> Option<Color32> {
    if text.len() != 7 || !text.starts_with('#') {
        return None;
    }
    let value = u32::from_str_radix(&text[1..], 16).ok()?;
    Some(Color32::from_rgb(
        (value >> 16) as u8,
        (value >> 8) as u8,
        value as u8,
    ))
}

fn cell(ui: &mut Ui, text: impl Into<String>, width: f32, height: f32, color: Color32, mono: bool) {
    let mut text = RichText::new(text).color(color).size(13.0);
    if mono {
        text = text.monospace();
    }
    ui.add_sized([width, height], egui::Label::new(text).truncate());
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
