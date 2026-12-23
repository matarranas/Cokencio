use crate::{native::sound, scenario, Error, Result};
use cokencio_domain::{
    capture_inventory, display_name, hero_progress, schedule_alerts, Account, Alert, AlertGate,
    AlertHistoryEntry, AlertHistoryKey, AlertSource, AlertTarget, Boost, Catalog, DomainState,
    Drift, Edit, GameId, HelperStatus, HelperWork, InventoryCorrection, InventoryRow, Maintenance,
    Rules, Tag, Tone, Tracker, UnixMillis, Upgrade,
};
use cokencio_storage::{
    drive::{Authorization, DriveSync, OAuthClient, Status, TokenVault},
    ingest::{self, Clipboard, Queue, WatchSettings},
    utc_now, Backup, Config, Database, ExternalFiles,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{mpsc::SyncSender, Arc},
    time::Duration,
};
use tokio::sync::{mpsc, watch};
use url::Url;

pub trait Device: Send + Sync {
    fn clipboard(&self) -> Arc<dyn Clipboard>;
    fn vault(&self) -> Arc<dyn TokenVault>;
    fn oauth_secret_vault(&self, _client_id: &str) -> Option<Arc<dyn TokenVault>> {
        None
    }
    fn bundled_oauth_client(&self) -> Option<PathBuf> {
        None
    }
    fn managed_oauth_vault(&self, _client_id: &str) -> Option<Arc<dyn TokenVault>> {
        None
    }
    fn open_url(&self, url: &Url) -> Result<()>;
    fn copy(&self, text: &str, html: Option<&str>) -> Result<()>;
}

pub const MEDAL_SHOP_ACTIVITY: &str = "Comprar martillo de construcción";
pub const OAUTH_CLIENT_ID_KEY: &str = "oauthClientId";
pub const OAUTH_SAVED_SECRET_KEY: &str = "oauthSavedDesktopSecret";

pub fn alert_name(catalog: &Catalog, target: &AlertTarget) -> String {
    match target.source {
        AlertSource::Forge => "Forja".into(),
        AlertSource::Star => "Bonus".into(),
        AlertSource::Clock => "Reloj".into(),
        AlertSource::MedalShop => MEDAL_SHOP_ACTIVITY.into(),
        _ => {
            let id = serde_json::from_str::<cokencio_domain::Identity>(&target.element)
                .ok()
                .and_then(|identity| identity.path.last().copied())
                .or_else(|| target.element.parse().ok().map(GameId));
            id.map_or_else(|| target.element.clone(), |id| display_name(catalog, id))
        }
    }
}

fn isolated_alert(
    batch: &[Alert],
    schedule: &BTreeSet<Alert>,
    now: UnixMillis,
    last_audio: Option<UnixMillis>,
    config: &Config,
    muted: &BTreeSet<Tag>,
) -> bool {
    let cadence = u64::from(config.audio_interval_seconds) * 1_000;
    batch.len() == 1
        && last_audio.is_none_or(|last| now.0.abs_diff(last.0) > cadence)
        && !schedule
            .iter()
            .skip_while(|alert| alert.scheduled <= now)
            .take_while(|alert| alert.scheduled.0.abs_diff(now.0) <= cadence)
            .any(|alert| {
                !muted.contains(&alert.target.account)
                    && (!config.pause_warnings || alert.warning_minutes.is_none())
            })
}

#[derive(Clone)]
pub struct Paths {
    pub data: PathBuf,
    pub defaults: PathBuf,
}

#[derive(Clone)]
pub struct Village {
    pub account: Account,
    pub upgrades: Vec<Upgrade>,
    pub inventory: Vec<InventoryRow>,
    pub trackers: BTreeMap<Tracker, UnixMillis>,
    pub helpers: BTreeMap<GameId, HelperWork>,
    pub maxed_night_groups: BTreeSet<String>,
    pub group_boosts: BTreeMap<String, [Boost; 2]>,
}

impl Village {
    pub fn helper_status(
        &self,
        id: GameId,
        clock: HelperWork,
        rules: &Rules,
        now: UnixMillis,
    ) -> HelperStatus {
        let elapsed = now
            .0
            .saturating_sub(self.account.capture.captured_at().0)
            .max(0) as u64;
        let assigned = self
            .upgrades
            .iter()
            .filter(|upgrade| {
                rules
                    .groups
                    .get(&upgrade.id.group)
                    .and_then(|rule| rule.helper)
                    == Some(id)
                    && (upgrade.projection.helper.active_ms > 0
                        || upgrade.projection.helper.recurrence.is_some())
            })
            .max_by_key(|upgrade| upgrade.finish);
        assigned.filter(|upgrade| now < upgrade.finish).map_or_else(
            || clock.status(elapsed, false),
            |upgrade| upgrade.projection.helper.status(elapsed, false),
        )
    }
}

#[derive(Clone)]
pub struct Snapshot {
    pub villages: Arc<Vec<Village>>,
    pub rules: Arc<Rules>,
    pub catalog: Arc<Catalog>,
    pub config: Config,
    pub alerts: Arc<BTreeSet<Alert>>,
    pub alert_history: Arc<Vec<AlertHistoryEntry>>,
    alert_visibility: Arc<BTreeMap<Tag, AlertVisibility>>,
    pub unread: usize,
    pub drifts: Arc<Vec<Drift>>,
    pub maintenance: Arc<Vec<Maintenance>>,
    pub drive: Status,
    pub drive_available: bool,
    pub drive_connecting: bool,
    pub drive_disconnecting: bool,
    pub importing: bool,
    pub clipboard_ready: bool,
    pub lab: Option<scenario::Report>,
    pub now: UnixMillis,
}

impl Snapshot {
    pub fn visible_alert_history(&self) -> impl DoubleEndedIterator<Item = &AlertHistoryEntry> {
        self.alert_history
            .iter()
            .filter(|entry| alert_visible(&self.alert_visibility, &entry.target))
    }
}

struct AlertVisibility {
    hide_night: bool,
    hide_pets: bool,
}

fn alert_visible(visibility: &BTreeMap<Tag, AlertVisibility>, target: &AlertTarget) -> bool {
    visibility
        .get(&target.account)
        .is_none_or(|flags| match target.source {
            AlertSource::NightUpgrade => !flags.hide_night,
            AlertSource::MainUpgrade if flags.hide_pets => {
                !serde_json::from_str::<cokencio_domain::Identity>(&target.element)
                    .is_ok_and(|id| id.group == "pets")
            }
            _ => true,
        })
}

pub const CARD_FREE_COLOR_KEY: &str = "cardFreeColor";
pub const CARD_WORKING_COLOR_KEY: &str = "cardWorkingColor";

pub const CARD_BUILDERS_COLOR_KEY: &str = "cardBuildersColor";
pub const CARD_LAB_COLOR_KEY: &str = "cardLabColor";
pub const CARD_PETS_COLOR_KEY: &str = "cardPetsColor";
pub const CARD_HELPERS_COLOR_KEY: &str = "cardHelpersColor";
pub const CARD_UPGRADE_COLOR_KEY: &str = "cardUpgradeNameColor";
pub const CARD_TEXT_COLORS: [(&str, &str); 5] = [
    (CARD_BUILDERS_COLOR_KEY, "Constructores"),
    (CARD_LAB_COLOR_KEY, "Laboratorio"),
    (CARD_PETS_COLOR_KEY, "Mascotas"),
    (CARD_HELPERS_COLOR_KEY, "Ayudantes"),
    (CARD_UPGRADE_COLOR_KEY, "Nombres de mejoras"),
];

pub enum Command {
    Edit(Tag, Edit),
    Reorder(Tag, Tag),
    SaveConfig(Box<Config>),
    ResetColors,
    PasteClipboard,
    ImportText(String),
    ImportFile(PathBuf),
    ImportCaptureFile(PathBuf),
    ImportBackup(PathBuf),
    ExportBackup(PathBuf),
    ImportLegacy(PathBuf),
    ImportCatalog(PathBuf),
    Catalog(GameId, String),
    Correct(Tag, InventoryCorrection),
    Maintenance(Maintenance, bool),
    ClearDrifts,
    ReadNotifications,
    DismissAlerts(BTreeSet<AlertHistoryKey>),
    ExportHeroes,
    Copy(String),
    TestTone(Tone, u8, u8),
    TestSpeech(u8, Option<PathBuf>, Option<PathBuf>),
    OpenLab,
    ResumeLiveAudio,
    RunScenario(scenario::Options),
    StopScenario,
    ConnectDrive,
    CancelDrive,
    SyncDrive,
    ImportDriveClient(PathBuf),
    DriveCallback(String),
    DisconnectDrive,
}

impl Command {
    fn import_label(&self) -> Option<String> {
        match self {
            Self::PasteClipboard => Some("Portapapeles".into()),
            Self::ImportText(_) => Some("JSON pegado".into()),
            Self::ImportFile(path)
            | Self::ImportCaptureFile(path)
            | Self::ImportLegacy(path)
            | Self::ImportBackup(path) => Some(path.display().to_string()),
            _ => None,
        }
    }
}

fn source_label(source: &ingest::Source) -> String {
    match source {
        ingest::Source::Clipboard => "Portapapeles automático".into(),
        ingest::Source::Manual => "Importar JSON".into(),
        ingest::Source::File(path) => path.display().to_string(),
    }
}

pub struct Channel {
    pub commands: mpsc::Sender<Command>,
    pub snapshots: watch::Receiver<Option<Arc<Snapshot>>>,
    pub notices: mpsc::UnboundedReceiver<Notice>,
}

pub enum Notice {
    Info(String),
    Error(String),
    ClipboardText(String),
    Imported(String),
    LabOpened(Channel),
}

#[derive(Clone)]
struct Notifications {
    tx: mpsc::UnboundedSender<Notice>,
    repaint: Arc<dyn Fn() + Send + Sync>,
}

impl Notifications {
    fn send(&self, notice: Notice) {
        if self.tx.send(notice).is_ok() {
            (self.repaint)();
        }
    }
}

#[derive(Clone, Copy)]
pub enum Platform {
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    Desktop,
    #[cfg(target_os = "android")]
    Mobile,
}

pub fn start(
    paths: Paths,
    device: Arc<dyn Device>,
    platform: Platform,
    repaint: impl Fn() + Send + Sync + 'static,
) -> Result<Channel> {
    start_worker(paths, device, platform, Arc::new(repaint), false)
}

fn start_worker(
    paths: Paths,
    device: Arc<dyn Device>,
    platform: Platform,
    repaint: Arc<dyn Fn() + Send + Sync>,
    sandbox: bool,
) -> Result<Channel> {
    let (commands, rx) = mpsc::channel(64);
    let (snapshot, snapshots) = watch::channel(None);
    let (tx, notice_rx) = mpsc::unbounded_channel();
    let notices = Notifications { tx, repaint };
    std::thread::Builder::new()
        .name("cokencio-state".into())
        .spawn(move || {
            let result = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .map_err(Error::from)
                .and_then(|runtime| {
                    runtime.block_on(run(
                        paths,
                        device,
                        platform,
                        rx,
                        snapshot,
                        notices.clone(),
                        sandbox,
                    ))
                });
            if let Err(error) = result {
                notices.send(Notice::Error(error.to_string()));
            }
        })?;
    Ok(Channel {
        commands,
        snapshots,
        notices: notice_rx,
    })
}

enum JobEvent {
    DriveFinished(Result<bool>),
    DriveDisconnected(Result<()>),
}

struct Worker {
    db: Database,
    db_path: PathBuf,
    files: ExternalFiles,
    defaults: PathBuf,
    rules: Arc<Rules>,
    catalog: Arc<Catalog>,
    config: Config,
    state: DomainState,
    saved: Vec<Account>,
    villages: Arc<Vec<Village>>,
    alerts: Arc<BTreeSet<Alert>>,
    gate: AlertGate,
    last_audio: Option<UnixMillis>,
    history_gate: AlertGate,
    alert_history: Arc<Vec<AlertHistoryEntry>>,
    expiries: Vec<AlertTarget>,
    checked_expiries: BTreeSet<AlertTarget>,
    pending_completions: BTreeSet<Tag>,
    alert_visibility: Arc<BTreeMap<Tag, AlertVisibility>>,
    unread_alerts: BTreeSet<AlertHistoryKey>,
    queue: Queue,
    events: mpsc::UnboundedReceiver<ingest::Event>,
    event_sender: mpsc::UnboundedSender<ingest::Event>,
    progress: watch::Receiver<ingest::Progress>,
    clipboard_ready: Option<watch::Receiver<bool>>,
    settings: watch::Sender<WatchSettings>,
    watch_stop: watch::Sender<bool>,
    drive: Option<Arc<DriveSync>>,
    drive_status: Option<watch::Receiver<Status>>,
    #[cfg(target_os = "android")]
    oauth: Option<Arc<OAuthClient>>,
    authorization: Option<Authorization>,
    drive_cancel: Option<watch::Sender<bool>>,
    drive_disconnecting: bool,
    drive_sync_requested: bool,
    device: Arc<dyn Device>,
    platform: Platform,
    drive_jobs: mpsc::Sender<JobEvent>,
    audio: SyncSender<sound::Sound>,
    notices: Notifications,
    lab: Option<scenario::Lab>,
    live_audio_paused: bool,
}

impl Worker {
    fn watch_sources(&mut self) {
        self.watch_stop.send_replace(true);
        let (stop, rx) = watch::channel(false);
        let (queue, _) = ingest::start(
            self.db_path.clone(),
            self.rules.clone(),
            self.catalog.clone(),
            rx.clone(),
            self.event_sender.clone(),
        );
        self.progress = queue.progress();
        let (ready, _) = ingest::watch_clipboard(
            self.device.clipboard(),
            queue.clone(),
            self.settings.subscribe(),
            rx.clone(),
        );
        self.clipboard_ready = Some(ready);
        ingest::watch_folder(queue.clone(), self.settings.subscribe(), rx);
        self.queue = queue;
        self.watch_stop = stop;
    }

    fn refresh(&mut self, replace: bool, now: UnixMillis) -> Result<()> {
        let Backup {
            accounts,
            drifts,
            maintenance,
            adjustments,
            ..
        } = self.db.backup()?;
        if replace {
            self.state = DomainState::default();
            self.saved.clear();
            self.pending_completions.clear();
            self.checked_expiries.clear();
        }
        for account in &accounts {
            if !self.saved.iter().any(|old| old == account) {
                self.state.merge_account(account.clone(), &self.rules)?;
            }
        }
        self.state.drifts = drifts;
        self.state.maintenance = maintenance;
        let mut villages = Vec::with_capacity(accounts.len());
        for account in &accounts {
            let tag = account.capture.tag();
            let at = account.capture.captured_at();
            let mut inventory = capture_inventory(&account.capture, &self.rules)?;
            for adjustment in adjustments
                .iter()
                .filter(|row| &row.tag == tag && row.captured_at == at)
            {
                if let Some(row) = inventory.iter_mut().find(|row| {
                    row.category == adjustment.row.category && row.id == adjustment.row.id
                }) {
                    row.clone_from(&adjustment.row);
                }
            }
            let mut trackers = BTreeMap::new();
            for key in [Tracker::Forge, Tracker::Star, Tracker::Clock] {
                if let Some(deadline) = account.tracker(key, &self.rules)? {
                    trackers.insert(key, deadline);
                }
            }
            let helpers = account.capture.helper_clocks()?;
            let mut maxed_night_groups = BTreeSet::new();
            let mut group_boosts = BTreeMap::new();
            for (name, rule) in &self.rules.groups {
                let boosts = account.capture.group_boosts(rule, &self.rules)?;
                if boosts.iter().any(|boost| boost.remaining(0) > 0) {
                    group_boosts.insert(name.clone(), boosts);
                }
                if rule.night_village && account.capture.group_at_maximum(rule)? {
                    maxed_night_groups.insert(name.clone());
                }
            }
            villages.push(Village {
                account: account.clone(),
                upgrades: self.state.upgrades(tag).to_vec(),
                inventory,
                trackers,
                helpers,
                maxed_night_groups,
                group_boosts,
            });
        }
        self.alert_visibility = Arc::new(
            accounts
                .iter()
                .filter_map(|account| {
                    let metadata = &account.metadata;
                    (metadata.hide_bb || metadata.hide_pets).then(|| {
                        (
                            account.capture.tag().clone(),
                            AlertVisibility {
                                hide_night: metadata.hide_bb,
                                hide_pets: metadata.hide_pets,
                            },
                        )
                    })
                })
                .collect(),
        );
        self.saved = accounts;
        self.villages = Arc::new(villages);
        self.schedule()?;
        self.reconcile_alert_history(now)
    }

    fn reconcile_alert_history(&mut self, now: UnixMillis) -> Result<()> {
        let stale = self
            .alert_history
            .iter()
            .filter(|entry| !self.is_current_alert(entry, now))
            .map(AlertHistoryEntry::key)
            .collect();
        self.dismiss_alerts(&stale)
    }

    fn is_current_alert(&self, entry: &AlertHistoryEntry, now: UnixMillis) -> bool {
        let target = &entry.target;
        let Some(village) = self
            .villages
            .iter()
            .find(|village| village.account.capture.tag() == &target.account)
        else {
            return true;
        };
        match target.source {
            AlertSource::MedalShop => village.account.metadata.medal_shop_at == Some(target.due),
            AlertSource::Forge | AlertSource::Star | AlertSource::Clock => {
                let tracker = match target.source {
                    AlertSource::Forge => Tracker::Forge,
                    AlertSource::Clock => Tracker::Clock,
                    _ => Tracker::Star,
                };
                village.trackers.get(&tracker) == Some(&target.due)
            }
            AlertSource::Helper => target
                .element
                .parse()
                .ok()
                .map(GameId)
                .and_then(|id| village.helpers.get(&id).map(|&clock| (id, clock)))
                .is_some_and(|(id, clock)| {
                    village.helper_status(id, clock, &self.rules, now) == HelperStatus::Free
                        && (village.account.capture.captured_at() <= target.due
                            || village.helper_status(
                                id,
                                clock,
                                &self.rules,
                                village.account.capture.captured_at(),
                            ) == HelperStatus::Free)
                }),
            AlertSource::MainUpgrade | AlertSource::NightUpgrade => {
                let Ok(id) = serde_json::from_str::<cokencio_domain::Identity>(&target.element)
                else {
                    return true;
                };
                if entry.warning_minutes.is_some() {
                    return target.due > now
                        && village
                            .upgrades
                            .iter()
                            .any(|upgrade| upgrade.id == id && upgrade.finish == target.due);
                }
                if village.maxed_night_groups.contains(&id.group) {
                    return false;
                }
                let captured_at = village.account.capture.captured_at();
                if captured_at < target.due {
                    return true;
                }
                let capacity = self
                    .rules
                    .groups
                    .get(&id.group)
                    .map_or(0, |rule| rule.capacity);
                if cokencio_domain::available_slots(
                    &village.upgrades,
                    &id.group,
                    capacity,
                    captured_at,
                ) == 0
                {
                    return false;
                }
                // A free slot in the group can belong to a different completion.
                village
                    .account
                    .metadata
                    .completed_slots
                    .get(&id.group)
                    .is_some_and(|slots| {
                        slots.iter().any(|slot| {
                            slot.id == id && slot.estimated_at == target.due && slot.count > 0
                        })
                    })
            }
        }
    }

    fn dismiss_alerts(&mut self, keys: &BTreeSet<AlertHistoryKey>) -> Result<()> {
        if !keys.is_empty() {
            self.db.dismiss_alerts(keys)?;
            Arc::make_mut(&mut self.alert_history).retain(|entry| !keys.contains(&entry.key()));
            self.unread_alerts.retain(|key| !keys.contains(key));
        }
        Ok(())
    }

    fn schedule(&mut self) -> Result<()> {
        let targets = self.state.alert_targets(&self.rules)?;
        self.expiries = targets
            .iter()
            .filter(|target| {
                !matches!(
                    target.source,
                    AlertSource::MainUpgrade | AlertSource::NightUpgrade
                )
            })
            .cloned()
            .collect();
        self.alerts = Arc::new(schedule_alerts(
            targets
                .into_iter()
                .filter(|target| alert_visible(&self.alert_visibility, target)),
            &self.config.warning_minutes,
        ));
        Ok(())
    }

    fn poll(&mut self, now: UnixMillis) -> Result<()> {
        let started = std::time::Instant::now();
        let completed = self.state.tick(now, &self.rules)?;
        self.pending_completions
            .extend(completed.into_iter().map(|(tag, _)| tag));
        let tags = &self.pending_completions;
        if !tags.is_empty() {
            self.db.save_completion_batch(
                tags.iter().filter_map(|tag| self.state.accounts().get(tag)),
                &self.rules,
            )?;
        }
        if !tags.is_empty() {
            for village in Arc::make_mut(&mut self.villages)
                .iter_mut()
                .filter(|village| tags.contains(village.account.capture.tag()))
            {
                let tag = village.account.capture.tag();
                if let Some(account) = self.state.accounts().get(tag) {
                    village
                        .account
                        .metadata
                        .completed_slots
                        .clone_from(&account.metadata.completed_slots);
                }
            }
        }
        let muted = self
            .villages
            .iter()
            .filter(|village| village.account.metadata.mute_alerts)
            .map(|village| village.account.capture.tag().clone())
            .collect();
        let batch = self.gate.dispatch(
            &self.alerts,
            now,
            self.config.audio_interval_seconds,
            &muted,
            self.config.mute_all || self.live_audio_paused,
            self.config.pause_warnings,
        )?;
        if let Some(alert) = batch.iter().max_by_key(|alert| {
            (
                alert.warning_minutes.is_none(),
                alert.tone == Tone::Principal,
            )
        }) {
            let speech = (sound::SPEECH_SUPPORTED
                && self.config.speech_alerts
                && isolated_alert(
                    &batch,
                    &self.alerts,
                    now,
                    self.last_audio,
                    &self.config,
                    &muted,
                ))
            .then(|| self.speech(self.spoken_alert(alert)));
            self.last_audio = Some(now);
            self.play(sound::Sound {
                tone: alert.tone,
                variant: self.tone_variant(alert.tone),
                volume: self.config.volume_percent,
                preview: false,
                speech,
            });
            if batch.len() > 1 {
                self.notice(format!("{} alertas agrupadas", batch.len()));
            }
        }
        self.pending_completions.clear();
        let visual_warnings = self.history_gate.dispatch(
            &self.alerts,
            now,
            1,
            &BTreeSet::new(),
            false,
            self.config.pause_warnings,
        )?;
        self.record_alert_history(now, &visual_warnings)?;
        self.advance_lab(now, batch.len(), started.elapsed().as_millis())
    }

    fn spoken_alert(&self, alert: &Alert) -> String {
        let target = &alert.target;
        let account = self
            .state
            .accounts()
            .get(&target.account)
            .map_or(target.account.as_str(), Account::display_name);
        let item = alert_name(&self.catalog, target);
        let account: String = account.chars().take(90).collect();
        let item: String = item.chars().take(90).collect();
        match alert.warning_minutes {
            Some(1) => format!("En {account}, {item} termina en un minuto."),
            Some(minutes) => format!("En {account}, {item} termina en {minutes} minutos."),
            None if matches!(
                target.source,
                AlertSource::MainUpgrade | AlertSource::NightUpgrade
            ) =>
            {
                format!("En {account}, ya terminó la mejora: {item}.")
            }
            None if target.source == AlertSource::MedalShop => {
                format!("En {account}, ya puedes comprar el martillo de construcción.")
            }
            None => format!("En {account}, {item} ya está disponible."),
        }
    }

    fn speech(&self, text: String) -> sound::Speech {
        let piper = self
            .db_path
            .parent()
            .and_then(|profile| sound::Piper::configured(&self.config, profile));
        sound::Speech { text, piper }
    }

    fn play(&self, sound: sound::Sound) {
        if let Err(error) = self.audio.try_send(sound) {
            self.notices.send(Notice::Error(format!(
                "No se pudo reproducir el aviso: {error}"
            )));
        }
    }

    fn tone_variant(&self, tone: Tone) -> u8 {
        let value = match tone {
            Tone::Principal => &self.config.tones.principal,
            Tone::Auxiliary => &self.config.tones.auxiliar,
            Tone::Helper => &self.config.tones.ayudante,
        };
        value
            .as_deref()
            .and_then(|value| value.parse().ok())
            .unwrap_or(0)
    }

    fn record_alert_history(&mut self, now: UnixMillis, batch: &[Alert]) -> Result<()> {
        let mut entries = Vec::new();
        let saved: BTreeSet<_> = self
            .alert_history
            .iter()
            .map(|entry| (&entry.target, entry.warning_minutes))
            .collect();
        let mut current = BTreeSet::new();
        for (tag, account) in self.state.accounts() {
            for (group, completions) in &account.metadata.completed_slots {
                let source = if self
                    .rules
                    .groups
                    .get(group)
                    .is_some_and(|rule| rule.night_village)
                {
                    AlertSource::NightUpgrade
                } else {
                    AlertSource::MainUpgrade
                };
                for completion in completions
                    .iter()
                    .filter(|completion| completion.estimated_at <= now)
                {
                    current.insert((
                        AlertTarget {
                            account: tag.clone(),
                            element: serde_json::to_value(&completion.id)?.to_string(),
                            source,
                            due: completion.estimated_at,
                        },
                        Some(completion.count),
                    ));
                }
            }
        }
        current.extend(
            self.expiries
                .iter()
                .filter(|target| target.due <= now)
                .cloned()
                .map(|target| (target, None)),
        );
        let mut checked = BTreeSet::new();
        for (target, count) in current {
            if self.checked_expiries.contains(&target) || saved.contains(&(&target, None)) {
                checked.insert(target);
                continue;
            }
            let entry = AlertHistoryEntry {
                at: target.due,
                target,
                count,
                warning_minutes: None,
            };
            if self.is_current_alert(&entry, now) {
                checked.insert(entry.target.clone());
                entries.push(entry);
            }
        }
        for alert in batch.iter().filter(|alert| alert.warning_minutes.is_some()) {
            if !saved.contains(&(&alert.target, alert.warning_minutes)) {
                let entry = AlertHistoryEntry {
                    at: now,
                    target: alert.target.clone(),
                    count: None,
                    warning_minutes: alert.warning_minutes,
                };
                if self.is_current_alert(&entry, now) {
                    entries.push(entry);
                }
            }
        }
        if !entries.is_empty() {
            let inserted = self.db.append_alert_history(entries)?;
            if !inserted.is_empty() {
                self.unread_alerts.extend(
                    inserted
                        .iter()
                        .filter(|entry| entry.warning_minutes.is_none())
                        .map(AlertHistoryEntry::key),
                );
                let history = Arc::make_mut(&mut self.alert_history);
                history.extend(inserted);
                history.sort_by_key(|entry| entry.at);
            }
        }
        self.checked_expiries = checked;
        self.reconcile_alert_history(now)
    }

    fn snapshot(&self, now: UnixMillis) -> Snapshot {
        Snapshot {
            villages: self.villages.clone(),
            rules: self.rules.clone(),
            catalog: self.catalog.clone(),
            config: self.config.clone(),
            alerts: self.alerts.clone(),
            alert_history: self.alert_history.clone(),
            alert_visibility: self.alert_visibility.clone(),
            unread: self
                .unread_alerts
                .iter()
                .filter(|(target, _)| alert_visible(&self.alert_visibility, target))
                .count(),
            drifts: Arc::new(self.state.drifts.clone()),
            maintenance: Arc::new(self.state.maintenance.clone()),
            drive: self
                .drive_status
                .as_ref()
                .map_or(Status::Offline, |status| *status.borrow()),
            drive_available: self.drive.is_some(),
            drive_connecting: self.drive_cancel.is_some() || self.authorization.is_some(),
            drive_disconnecting: self.drive_disconnecting,
            importing: self.progress.borrow().processing,
            clipboard_ready: self
                .clipboard_ready
                .as_ref()
                .is_some_and(|status| *status.borrow()),
            lab: self.lab.as_ref().map(|lab| lab.report.clone()),
            now,
        }
    }

    fn notice(&self, text: impl Into<String>) {
        self.notices.send(Notice::Info(text.into()));
    }

    fn account_label<'a>(&'a self, tag: &'a Tag) -> &'a str {
        self.saved
            .iter()
            .find(|account| account.capture.tag() == tag)
            .map_or(tag.as_str(), |account| account.display_name())
    }

    fn load_catalog(&mut self, path: &Path, now: UnixMillis) -> Result<()> {
        let source = std::fs::File::open(path)?;
        let mut document: serde_json::Value =
            serde_json::from_reader(std::io::BufReader::new(source))?;
        if let Some(entries) = document.as_object_mut() {
            if let Some(nested) = ["catalogo_es_mx", "catalogo", "diccionario"]
                .into_iter()
                .find_map(|key| entries.remove(key))
            {
                document = nested;
            }
        }
        let imported: Catalog = serde_json::from_value(document)?;
        if imported.is_empty() {
            return Err(Error::Platform("El diccionario está vacío.".into()));
        }
        let mut catalog = self.catalog.as_ref().clone();
        catalog.extend(imported);
        self.edit_catalog(catalog, now)
    }

    fn edit_catalog(&mut self, catalog: Catalog, now: UnixMillis) -> Result<()> {
        self.db
            .edit_catalog(&self.catalog, &catalog, now, &self.rules)?;
        self.install_catalog(catalog)
    }

    fn install_catalog(&mut self, catalog: Catalog) -> Result<()> {
        if *self.catalog != catalog {
            self.files.save_catalog(&catalog)?;
            self.catalog = Arc::new(catalog);
            self.watch_sources();
        }
        Ok(())
    }

    fn refresh_synced_catalog(&mut self) -> Result<()> {
        let mut catalog = self.catalog.as_ref().clone();
        self.db.apply_synced_catalog(&mut catalog, &self.rules)?;
        self.install_catalog(catalog)
    }

    fn apply_config(&mut self, config: &mut Config) -> Result<()> {
        let changed = [OAUTH_CLIENT_ID_KEY, "oauthRedirect"]
            .into_iter()
            .any(|key| config.extra.get(key) != self.config.extra.get(key));
        let replacement = if changed {
            if self.drive_cancel.is_some()
                || self.authorization.is_some()
                || self.drive_disconnecting
            {
                return Err(Error::Platform(
                    "Termina o cancela la conexión antes de cambiar el cliente de Drive.".into(),
                ));
            }
            config.sync.enabled = false;
            Some(create_drive(
                config,
                self.device.as_ref(),
                &self.db_path,
                &self.rules,
            )?)
        } else {
            None
        };
        self.files.save_config(config)?;
        if let Some((oauth, drive)) = replacement {
            self.replace_drive(oauth, drive);
        }
        Ok(())
    }

    fn replace_drive(&mut self, oauth: Option<Arc<OAuthClient>>, drive: Option<Arc<DriveSync>>) {
        #[cfg(target_os = "android")]
        {
            self.oauth = oauth;
        }
        #[cfg(not(target_os = "android"))]
        drop(oauth);
        self.drive_status = drive.as_ref().map(|drive| drive.status());
        self.drive = drive;
        self.authorization = None;
    }

    async fn command(&mut self, command: Command, now: UnixMillis) -> Result<()> {
        if self.lab.is_some()
            && !matches!(
                command,
                Command::Edit(..)
                    | Command::Reorder(..)
                    | Command::ReadNotifications
                    | Command::DismissAlerts(..)
                    | Command::TestTone(..)
                    | Command::RunScenario(..)
                    | Command::StopScenario
            )
        {
            return Err(Error::Platform(
                "Operación disponible en las cuentas reales.".into(),
            ));
        }
        let command = match command {
            Command::ImportFile(path)
                if path
                    .file_name()
                    .is_some_and(|name| name == "cuentas_coc_web.json") =>
            {
                Command::ImportLegacy(path)
            }
            Command::ImportFile(path) => {
                let bytes = std::fs::read(&path)?;
                let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
                let document: serde_json::Value = serde_json::from_slice(bytes)?;
                if document.get("tag").is_some() && document.get("timestamp").is_some() {
                    self.queue
                        .submit(serde_json::from_value(document)?, ingest::Source::Manual)
                        .await?;
                    return Ok(());
                }
                if document.get("format").is_some()
                    || document
                        .get("data")
                        .and_then(|data| data.get("format"))
                        .is_some()
                {
                    return Err(Error::Platform(
                        "Selecciona Restaurar respaldo para sustituir los datos locales.".into(),
                    ));
                }
                Command::ImportLegacy(path)
            }
            other => other,
        };
        let mut replace = false;
        match command {
            Command::Edit(tag, edit) => {
                self.db.edit(&tag, edit, now, &self.rules)?;
            }
            Command::Reorder(tag, other) => self.reorder(&tag, &other, now)?,
            Command::SaveConfig(mut config) => {
                self.apply_config(&mut config)?;
                self.config = *config;
                self.settings
                    .send_replace(WatchSettings::from(&self.config));
            }
            Command::ResetColors => {
                let path = self.defaults.join("config.example.json");
                let template: Config = serde_json::from_reader(std::fs::File::open(path)?)?;
                let mut config = self.config.clone();
                config.colors = template.colors;
                config.extra.remove(CARD_FREE_COLOR_KEY);
                config.extra.remove(CARD_WORKING_COLOR_KEY);
                for (key, _) in CARD_TEXT_COLORS {
                    config.extra.remove(key);
                }
                self.files.save_config(&config)?;
                self.config = config;
            }
            Command::PasteClipboard => {
                let clipboard = self.device.clipboard();
                let notices = self.notices.clone();
                tokio::spawn(async move {
                    let result = async {
                        let text = tokio::time::timeout(
                            Duration::from_secs(3),
                            tokio::task::spawn_blocking(move || clipboard.text()),
                        )
                        .await
                        .map_err(|_| {
                            Error::Platform("La lectura del portapapeles superó 3 segundos.".into())
                        })?
                        .map_err(|error| Error::Platform(error.to_string()))??;
                        let text =
                            text.filter(|text| !text.trim().is_empty()).ok_or_else(|| {
                                Error::Platform("El portapapeles no contiene texto.".into())
                            })?;
                        notices.send(Notice::ClipboardText(text));
                        Ok::<_, Error>(())
                    }
                    .await;
                    if let Err(error) = result {
                        notices.send(Notice::Error(format!("Portapapeles: {error}")));
                    }
                });
                return Ok(());
            }
            Command::ImportText(text) => {
                self.queue.submit_json(text, ingest::Source::Manual).await?;
                return Ok(());
            }
            Command::ImportCaptureFile(path) => {
                let text = std::fs::read_to_string(path)?;
                self.queue.submit_json(text, ingest::Source::Manual).await?;
                return Ok(());
            }
            Command::ImportFile(_) => {
                return Err(Error::Platform("No se pudo identificar el archivo.".into()))
            }
            Command::ImportBackup(path) => {
                let bytes = std::fs::read(&path)?;
                let input: serde_json::Value = serde_json::from_slice(
                    bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes),
                )?;
                if input.get("data").is_some() {
                    self.files.import_full_backup(&mut self.db, &path, false)?;
                    self.rules = Arc::new(load_profile_rules(&self.files, &self.defaults)?);
                    let catalog = load_catalog_with_defaults(&self.files, &self.defaults)?;
                    self.edit_catalog(catalog, now)?;
                    let (oauth, drive) = create_drive(
                        &self.config,
                        self.device.as_ref(),
                        &self.db_path,
                        &self.rules,
                    )?;
                    self.replace_drive(oauth, drive);
                    self.watch_sources();
                } else {
                    self.db.import_backup(&path, &self.rules)?;
                }
                replace = true;
                self.notice("Respaldo importado");
            }
            Command::ExportBackup(path) => {
                self.files.export_full_backup(&self.db, &path)?;
                self.notice("Respaldo guardado");
            }
            Command::ImportLegacy(path) => {
                self.db.migrate_legacy_once(&path, &self.rules)?;
                self.refresh(false, now)?;
                self.notices.send(Notice::Imported(format!(
                    "Datos anteriores importados · {} cuentas en el tablero",
                    self.villages.len()
                )));
                return Ok(());
            }
            Command::ImportCatalog(path) => {
                self.load_catalog(&path, now)?;
                self.notice("Catálogo importado");
            }
            Command::Catalog(id, name) => {
                let mut catalog = self.catalog.as_ref().clone();
                if name.trim().is_empty() {
                    catalog.remove(&id);
                } else {
                    catalog.insert(id, name.trim().to_owned());
                }
                self.edit_catalog(catalog, now)?;
            }
            Command::Correct(tag, correction) => {
                self.db.correct_inventory(&tag, correction, &self.rules)?;
            }
            Command::Maintenance(interval, add) => {
                if add {
                    self.db.record_maintenance(interval)?;
                } else {
                    self.db.remove_maintenance(interval)?;
                }
            }
            Command::ClearDrifts => self.db.clear_drifts()?,
            Command::DismissAlerts(keys) => return self.dismiss_alerts(&keys),
            Command::ReadNotifications => {
                self.unread_alerts.clear();
                self.state.mark_notifications_read();
                return Ok(());
            }
            Command::ExportHeroes => {
                let (text, html) = hero_table(
                    &self.saved,
                    &self.catalog,
                    &self.rules,
                    &self.config.colors.action,
                )?;
                self.device.copy(&text, Some(&html))?;
                self.notice("Progreso de héroes copiado");
                return Ok(());
            }
            Command::Copy(text) => {
                self.device.copy(&text, None)?;
                self.notice("Copiado al portapapeles");
                return Ok(());
            }
            Command::TestTone(tone, variant, volume) => {
                self.play(sound::Sound {
                    tone,
                    variant,
                    volume,
                    preview: true,
                    speech: None,
                });
                return Ok(());
            }
            Command::TestSpeech(volume, executable, model) => {
                let mut config = self.config.clone();
                config.piper_executable = executable;
                config.piper_model = model;
                let piper = self
                    .db_path
                    .parent()
                    .and_then(|profile| sound::Piper::configured(&config, profile));
                self.play(sound::Sound {
                    tone: Tone::Principal,
                    variant: 0,
                    volume,
                    preview: true,
                    speech: Some(sound::Speech {
                        text: "En la aldea de prueba, ya terminó la mejora del laboratorio.".into(),
                        piper,
                    }),
                });
                return Ok(());
            }
            Command::OpenLab => {
                if self.live_audio_paused {
                    return Ok(());
                }
                let channel = start_worker(
                    Paths {
                        data: PathBuf::new(),
                        defaults: self.defaults.clone(),
                    },
                    self.device.clone(),
                    self.platform,
                    self.notices.repaint.clone(),
                    true,
                )?;
                self.live_audio_paused = true;
                self.notices.send(Notice::LabOpened(channel));
                return Ok(());
            }
            Command::ResumeLiveAudio => {
                self.live_audio_paused = false;
                return Ok(());
            }
            Command::RunScenario(options) => return self.run_scenario(options, now),
            Command::StopScenario => {
                if let Some(lab) = &mut self.lab {
                    lab.report.active = false;
                    lab.settle_at = None;
                }
                return Ok(());
            }
            Command::ConnectDrive => return self.connect(),
            Command::CancelDrive => {
                self.cancel_drive_login();
                return Ok(());
            }
            Command::SyncDrive => {
                if self.config.sync.enabled && self.drive.is_some() {
                    self.db.request_sync()?;
                    self.drive_sync_requested = true;
                }
                return Ok(());
            }
            Command::ImportDriveClient(path) => return self.import_drive_client(&path),
            Command::DriveCallback(callback) => return self.callback(&callback),
            Command::DisconnectDrive => {
                self.cancel_drive_login();
                if self.drive_disconnecting {
                    return Ok(());
                }
                if let Some(drive) = &self.drive {
                    let mut config = self.config.clone();
                    config.sync.enabled = false;
                    self.files.save_config(&config)?;
                    self.config = config;
                    self.drive_disconnecting = true;
                    let drive = drive.clone();
                    let jobs = self.drive_jobs.clone();
                    tokio::spawn(async move {
                        let result = drive.disconnect().await.map_err(Error::from);
                        let _ = jobs.send(JobEvent::DriveDisconnected(result)).await;
                    });
                }
                return Ok(());
            }
        }
        self.refresh(replace, now)
    }

    fn run_scenario(&mut self, options: scenario::Options, now: UnixMillis) -> Result<()> {
        options.validate()?;
        let lab = self
            .lab
            .as_mut()
            .ok_or_else(|| Error::Platform("Abre el laboratorio de alertas.".into()))?;
        *lab = scenario::Lab {
            options,
            run_id: lab.run_id,
            report: scenario::Report {
                rounds: options.rounds,
                active: true,
                ..Default::default()
            },
            ..Default::default()
        };
        self.config.audio_interval_seconds = options.interval;
        self.config.mute_all = !options.audio;
        self.start_round(now)
    }

    fn start_round(&mut self, now: UnixMillis) -> Result<()> {
        let Some(lab) = &self.lab else {
            return Ok(());
        };
        let next = lab.report.round + 1;
        let mut backup = self.db.backup()?;
        let run_id = lab.run_id.wrapping_add(1);
        backup.accounts = lab.options.accounts(next, run_id, now, &self.rules)?;
        self.db.restore(backup, &self.rules)?;
        let old_alerts = self
            .alert_history
            .iter()
            .map(AlertHistoryEntry::key)
            .collect();
        self.dismiss_alerts(&old_alerts)?;
        self.gate = AlertGate::default();
        self.history_gate = AlertGate::default();
        self.refresh(true, now)?;
        let expected: BTreeSet<_> = self.state.alert_targets(&self.rules)?.into_iter().collect();
        let Some(lab) = &mut self.lab else {
            return Ok(());
        };
        lab.settle_at = expected
            .iter()
            .map(|target| target.due)
            .max()
            .map(|due| UnixMillis(due.0.saturating_add(2 * cokencio_domain::SECOND)));
        lab.run_id = run_id;
        lab.expected = expected;
        lab.received.clear();
        lab.report.round = next;
        lab.report.expected = lab.expected.len();
        lab.report.received = 0;
        lab.report.missing = 0;
        Ok(())
    }

    fn advance_lab(&mut self, now: UnixMillis, sound_batch: usize, poll_ms: u128) -> Result<()> {
        let Some(lab) = self.lab.as_mut().filter(|lab| lab.report.active) else {
            return Ok(());
        };
        let previous = lab.received.len();
        lab.received.extend(
            self.alert_history
                .iter()
                .filter(|entry| {
                    entry.warning_minutes.is_none() && lab.expected.contains(&entry.target)
                })
                .map(|entry| entry.target.clone()),
        );
        lab.report.received = lab.received.len();
        lab.report.history_batch = lab.report.history_batch.max(lab.report.received - previous);
        lab.report.sound_batch = lab.report.sound_batch.max(sound_batch);
        lab.report.max_poll_ms = lab.report.max_poll_ms.max(poll_ms);
        if lab.settle_at.is_some_and(|settle| now < settle) {
            return Ok(());
        }
        let missing = lab.expected.difference(&lab.received);
        lab.report.missing = missing.clone().count();
        lab.report.total_missing += lab.report.missing;
        if lab.report.missing > 0 {
            lab.report.examples = missing
                .take(5)
                .map(|target| {
                    format!(
                        "{} · {:?} · {}",
                        target.account.as_str(),
                        target.source,
                        target.element
                    )
                })
                .collect();
        }
        if lab.report.round < lab.report.rounds {
            self.start_round(now)?;
        } else {
            lab.report.active = false;
            lab.settle_at = None;
        }
        Ok(())
    }

    fn reorder(&mut self, tag: &Tag, other: &Tag, now: UnixMillis) -> Result<()> {
        let mut accounts: Vec<_> = self.saved.iter().collect();
        accounts.sort_by_key(|account| (account.metadata.order, account.capture.tag()));
        let first = accounts
            .iter()
            .position(|account| account.capture.tag() == tag);
        let second = accounts
            .iter()
            .position(|account| account.capture.tag() == other);
        if let (Some(first), Some(second)) = (first, second) {
            accounts.swap(first, second);
            let orders: Vec<_> = accounts
                .into_iter()
                .enumerate()
                .filter_map(|(index, account)| {
                    let order = u32::try_from(index).ok()?;
                    (order != account.metadata.order)
                        .then(|| (account.capture.tag().clone(), order))
                })
                .collect();
            self.db.set_orders(&orders, now, &self.rules)?;
        }
        Ok(())
    }

    fn import_drive_client(&mut self, path: &Path) -> Result<()> {
        let registration = DesktopOAuthClient::load(path)?;
        if std::env::var_os("COKENCIO_OAUTH_CLIENT_ID").is_some() {
            return Err(Error::Platform(
                "El cliente de Drive está configurado mediante COKENCIO_OAUTH_CLIENT_ID.".into(),
            ));
        }
        let mut config = self.config.clone();
        let secret = registration.secret.as_deref();
        if let Some(secret) = secret {
            self.device
                .oauth_secret_vault(&registration.id)
                .ok_or_else(|| {
                    Error::Platform("Carga de clientes OAuth disponible en escritorio.".into())
                })?
                .save(secret)?;
        }
        config
            .extra
            .insert(OAUTH_CLIENT_ID_KEY.into(), registration.id.into());
        config
            .extra
            .insert(OAUTH_SAVED_SECRET_KEY.into(), secret.is_some().into());
        config.sync.enabled = false;
        let (oauth, drive) =
            create_drive(&config, self.device.as_ref(), &self.db_path, &self.rules)?;
        self.files.save_config(&config)?;
        self.config = config;
        self.replace_drive(oauth, drive);
        self.connect()
    }

    fn connect(&mut self) -> Result<()> {
        if self.drive_cancel.is_some() || self.authorization.is_some() || self.drive_disconnecting {
            return Ok(());
        }
        if self.drive.is_none() {
            let (oauth, drive) = create_drive(
                &self.config,
                self.device.as_ref(),
                &self.db_path,
                &self.rules,
            )?;
            self.replace_drive(oauth, drive);
        }
        let drive = self
            .drive
            .clone()
            .ok_or_else(|| Error::Platform("Falta el cliente OAuth de Google Drive.".into()))?;
        match self.platform {
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            Platform::Desktop => {
                let device = self.device.clone();
                let jobs = self.drive_jobs.clone();
                let (cancel, mut cancellation) = watch::channel(false);
                self.drive_cancel = Some(cancel);
                tokio::spawn(async move {
                    let result = drive
                        .connect_desktop(
                            move |url| {
                                device
                                    .open_url(url)
                                    .map_err(|_| cokencio_storage::Error::Permission)
                            },
                            async move {
                                let _ = cancellation.wait_for(|&cancelled| cancelled).await;
                            },
                        )
                        .await
                        .map_err(Error::from);
                    let _ = jobs.send(JobEvent::DriveFinished(result)).await;
                });
            }
            #[cfg(target_os = "android")]
            Platform::Mobile => {
                let oauth = self
                    .oauth
                    .as_ref()
                    .ok_or_else(|| Error::Platform("Falta OAuth.".into()))?;
                let redirect = self
                    .config
                    .extra
                    .get("oauthRedirect")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("mx.cokencio.app://oauth/callback");
                let redirect = Url::parse(redirect)
                    .map_err(|_| Error::Platform("URI de retorno de Android inválido.".into()))?;
                let authorization = oauth.begin(redirect)?;
                self.device.open_url(&authorization.url)?;
                self.authorization = Some(authorization);
            }
        }
        let _ = drive;
        Ok(())
    }

    fn cancel_drive_login(&mut self) {
        self.authorization = None;
        if let Some(cancel) = &self.drive_cancel {
            cancel.send_replace(true);
        }
    }

    fn callback(&mut self, callback: &str) -> Result<()> {
        let drive = self
            .drive
            .clone()
            .ok_or_else(|| Error::Platform("Falta OAuth.".into()))?;
        let callback =
            Url::parse(callback).map_err(|_| Error::Platform("URI de retorno inválido.".into()))?;
        let authorization = self
            .authorization
            .take()
            .ok_or_else(|| Error::Platform("No hay autorización pendiente.".into()))?;
        let (cancel, _) = watch::channel(false);
        self.drive_cancel = Some(cancel);
        let jobs = self.drive_jobs.clone();
        tokio::spawn(async move {
            let result = drive
                .connect(authorization, &callback)
                .await
                .map(|()| true)
                .map_err(Error::from);
            let _ = jobs.send(JobEvent::DriveFinished(result)).await;
        });
        Ok(())
    }
}

type DriveClients = (Option<Arc<OAuthClient>>, Option<Arc<DriveSync>>);

struct DesktopOAuthClient {
    id: String,
    secret: Option<zeroize::Zeroizing<String>>,
}

impl DesktopOAuthClient {
    fn load(path: &Path) -> Result<Self> {
        let bytes = zeroize::Zeroizing::new(std::fs::read(path)?);
        Self::parse(&bytes)
    }

    fn parse(bytes: &[u8]) -> Result<Self> {
        #[derive(serde::Deserialize)]
        struct Registration<'a> {
            #[serde(borrow)]
            installed: Client<'a>,
        }
        #[derive(serde::Deserialize)]
        struct Client<'a> {
            client_id: &'a str,
            client_secret: Option<&'a str>,
        }
        let invalid = || {
            Error::Platform(
                "Selecciona el JSON de un cliente OAuth de tipo Aplicación de escritorio.".into(),
            )
        };
        let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
        let Registration { installed } = serde_json::from_slice(bytes).map_err(|_| invalid())?;
        if !installed.client_id.ends_with(".apps.googleusercontent.com") {
            return Err(invalid());
        }
        Ok(Self {
            id: installed.client_id.into(),
            secret: installed
                .client_secret
                .filter(|secret| !secret.trim().is_empty())
                .map(|secret| zeroize::Zeroizing::new(secret.to_owned())),
        })
    }
}

fn create_drive(
    config: &Config,
    device: &dyn Device,
    db_path: &Path,
    rules: &Arc<Rules>,
) -> Result<DriveClients> {
    let env_secret = || {
        std::env::var("COKENCIO_OAUTH_CLIENT_SECRET")
            .ok()
            .map(zeroize::Zeroizing::new)
    };
    let registration = if let Ok(id) = std::env::var("COKENCIO_OAUTH_CLIENT_ID") {
        Some(DesktopOAuthClient {
            id,
            secret: env_secret(),
        })
    } else if let Some(id) = config
        .extra
        .get(OAUTH_CLIENT_ID_KEY)
        .and_then(serde_json::Value::as_str)
    {
        let mut secret = env_secret();
        if secret.is_none()
            && config
                .extra
                .get(OAUTH_SAVED_SECRET_KEY)
                .and_then(serde_json::Value::as_bool)
                == Some(true)
        {
            secret = device
                .oauth_secret_vault(id)
                .ok_or_else(|| {
                    Error::Platform(
                        "Abre Cokencio en un escritorio para usar ese cliente OAuth.".into(),
                    )
                })?
                .load()?;
        }
        Some(DesktopOAuthClient {
            id: id.into(),
            secret,
        })
    } else {
        device
            .bundled_oauth_client()
            .map(|path| DesktopOAuthClient::load(&path))
            .transpose()?
    };
    let oauth = if let Some(client) = registration {
        Some(OAuthClient::new(client.id, client.secret, device.vault())?)
    } else if let (Some(id), Some(endpoint)) = (
        option_env!("COKENCIO_LOGIN_CLIENT_ID"),
        option_env!("COKENCIO_LOGIN_TOKEN_ENDPOINT"),
    ) {
        device
            .managed_oauth_vault(id)
            .map(|vault| OAuthClient::managed(id.into(), endpoint, vault))
            .transpose()?
    } else {
        None
    }
    .map(Arc::new);
    let drive = oauth
        .as_ref()
        .map(|oauth| DriveSync::new(db_path.to_owned(), rules.clone(), oauth.clone()).map(Arc::new))
        .transpose()?;
    Ok((oauth, drive))
}

fn load_profile_rules(files: &ExternalFiles, defaults: &Path) -> Result<Rules> {
    let mut rules = files.load_rules()?;
    let template = defaults.join("reglas_juego.json");
    if template.try_exists()? {
        let bundled: Rules = serde_json::from_reader(std::fs::File::open(template)?)?;
        // Apply the inventory schema to profiles created before these categories were available.
        rules.inventory_categories = bundled.inventory_categories;
        rules.inventory_families = bundled.inventory_families;
        for (category, exclusions) in bundled.inventory_exclusions {
            rules
                .inventory_exclusions
                .entry(category)
                .or_default()
                .extend(exclusions);
        }
        rules
            .catalog_hidden_families
            .extend(bundled.catalog_hidden_families);
        rules.catalog_night_ids.extend(bundled.catalog_night_ids);
        rules
            .catalog_primary_families
            .extend(bundled.catalog_primary_families);
        if rules.building_groups.is_empty() {
            rules.building_groups = bundled.building_groups;
        }
        for (family, name) in bundled.catalog_groups {
            rules.catalog_groups.entry(family).or_insert(name);
        }
    }
    Ok(rules)
}

fn load_catalog_with_defaults(files: &ExternalFiles, defaults: &Path) -> Result<Catalog> {
    let mut catalog = files.load_catalog()?;
    if let Some(bundled) = bundled_catalog(defaults)? {
        let mut changed = false;
        for (id, name) in bundled {
            match catalog.entry(id) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(name);
                    changed = true;
                }
                std::collections::btree_map::Entry::Occupied(mut entry)
                    if id.0 / 1_000_000 == 1
                        && !name.starts_with("Edificio")
                        && obsolete_building_label(id, entry.get()) =>
                {
                    entry.insert(name);
                    changed = true;
                }
                _ => {}
            }
        }
        if changed {
            files.save_catalog(&catalog)?;
        }
    }
    Ok(catalog)
}

fn bundled_catalog(defaults: &Path) -> Result<Option<Catalog>> {
    let template = defaults.join("catalogo_es_mx.json");
    if !template.try_exists()? {
        return Ok(None);
    }
    Ok(Some(serde_json::from_reader(std::fs::File::open(
        template,
    )?)?))
}

fn obsolete_building_label(id: GameId, label: &str) -> bool {
    let base = label.split_once(" · ").map_or(label, |(base, _)| base);
    base == "Edificio central de la aldea"
        || [
            "Edificio de la aldea principal ",
            "Edificio de la aldea nocturna ",
        ]
        .into_iter()
        .filter_map(|prefix| base.strip_prefix(prefix))
        .any(|suffix| suffix == format!("{:03}", id.0 % 1_000))
}

async fn run(
    paths: Paths,
    device: Arc<dyn Device>,
    platform: Platform,
    mut commands: mpsc::Receiver<Command>,
    snapshot: watch::Sender<Option<Arc<Snapshot>>>,
    notices: Notifications,
    sandbox: bool,
) -> Result<()> {
    let sandbox_directory = sandbox.then(tempfile::tempdir).transpose()?;
    let data = sandbox_directory
        .as_ref()
        .map_or(paths.data.as_path(), |dir| dir.path());
    let files = ExternalFiles::initialize(data, &paths.defaults)?;
    let config = files.load_config()?;
    let rules = Arc::new(load_profile_rules(&files, &paths.defaults)?);
    let mut catalog = load_catalog_with_defaults(&files, &paths.defaults)?;
    let db_path = data.join("cokencio.sqlite");
    let mut db = Database::open(&db_path)?;
    if let Some(bundled) = bundled_catalog(&paths.defaults)? {
        db.remember_catalog(&catalog, &bundled, &rules)?;
    }
    let previous = catalog.clone();
    db.apply_synced_catalog(&mut catalog, &rules)?;
    if catalog != previous {
        files.save_catalog(&catalog)?;
    }
    let catalog = Arc::new(catalog);
    let (settings, _) = watch::channel(WatchSettings::from(&config));
    let (watch_stop, watch_rx) = watch::channel(false);
    let (event_sender, events) = mpsc::unbounded_channel();
    let (queue, _) = ingest::start(
        db_path.clone(),
        rules.clone(),
        catalog.clone(),
        watch_rx.clone(),
        event_sender.clone(),
    );
    let progress = queue.progress();
    let (oauth, drive, clipboard_ready) = if sandbox {
        (None, None, None)
    } else {
        let (ready, _) = ingest::watch_clipboard(
            device.clipboard(),
            queue.clone(),
            settings.subscribe(),
            watch_rx.clone(),
        );
        ingest::watch_folder(queue.clone(), settings.subscribe(), watch_rx);
        let (oauth, drive) = match create_drive(&config, device.as_ref(), &db_path, &rules) {
            Ok(clients) => clients,
            Err(error) => {
                notices.send(Notice::Error(format!("Drive: {error}")));
                (None, None)
            }
        };
        (oauth, drive, Some(ready))
    };
    #[cfg(not(target_os = "android"))]
    drop(oauth);
    let (drive_jobs, mut jobs) = mpsc::channel(8);
    let report = notices.clone();
    let audio = sound::start(move |result| match result {
        Ok(()) => report.send(Notice::Info(
            "Prueba reproducida en la salida de audio predeterminada".into(),
        )),
        Err(error) => report.send(Notice::Error(error)),
    })?;
    let drive_status = drive.as_ref().map(|drive| drive.status());
    let alert_history = Arc::new(db.alert_history()?);
    let mut worker = Worker {
        db,
        db_path,
        files,
        defaults: paths.defaults,
        rules,
        catalog,
        config,
        state: DomainState::default(),
        saved: Vec::new(),
        villages: Arc::new(Vec::new()),
        alerts: Arc::new(BTreeSet::new()),
        gate: AlertGate::default(),
        last_audio: None,
        history_gate: AlertGate::default(),
        alert_history,
        expiries: Vec::new(),
        checked_expiries: BTreeSet::new(),
        pending_completions: BTreeSet::new(),
        alert_visibility: Arc::default(),
        unread_alerts: BTreeSet::new(),
        queue,
        events,
        event_sender,
        progress,
        clipboard_ready,
        settings,
        watch_stop,
        drive,
        drive_status,
        #[cfg(target_os = "android")]
        oauth,
        authorization: None,
        drive_cancel: None,
        drive_disconnecting: false,
        drive_sync_requested: false,
        device,
        platform,
        drive_jobs,
        audio,
        notices,
        lab: sandbox.then(scenario::Lab::default),
        live_audio_paused: false,
    };
    let mut now = utc_now()?;
    worker.refresh(false, now)?;
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut sync_tick = tokio::time::interval(Duration::from_secs(60));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    sync_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut sync_task: Option<tokio::task::JoinHandle<cokencio_storage::Result<bool>>> = None;
    let mut quick_retry_used = false;
    let mut report_sync = false;
    snapshot.send_replace(Some(Arc::new(worker.snapshot(now))));
    (worker.notices.repaint)();
    loop {
        tokio::select! {
            command = commands.recv() => {
                let Some(command) = command else { break; };
                now = utc_now()?;
                let operation = command.import_label();
                if let Err(error) = worker.command(command, now).await {
                    let text = operation.map_or_else(|| error.to_string(), |label| format!("{label}: {error}"));
                    worker.notices.send(Notice::Error(text));
                }
            }
            item = worker.events.recv() => {
                match item {
                    Some(ingest::Event::Imported { tag, source, .. }) => {
                        now = utc_now()?;
                        if let Err(error) = worker.refresh(false, now) {
                            worker.notices.send(Notice::Error(format!("Se guardó {}, pero no se pudo actualizar el tablero: {error}", worker.account_label(&tag))));
                        } else {
                            let text = format!("Captura importada · {}", worker.account_label(&tag));
                            worker.notices.send(if source == ingest::Source::Manual { Notice::Imported(text) } else { Notice::Info(text) });
                        }
                    }
                    Some(ingest::Event::Rejected { source, error }) => {
                        worker.notices.send(Notice::Error(format!("{}: {error}", source_label(&source))));
                    }
                    Some(ingest::Event::Duplicate { source: ingest::Source::Manual, tag }) => {
                        worker.notices.send(Notice::Error(format!("{}: ya existe una captura con fecha igual o más reciente.", worker.account_label(&tag))));
                    }
                    Some(_) => {}
                    None => break,
                }
            }
            _ = async {
                if let Some(status) = &mut worker.clipboard_ready {
                    if status.changed().await.is_err() { std::future::pending::<()>().await; }
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
            _ = async {
                if let Some(status) = &mut worker.drive_status {
                    if status.changed().await.is_err() { std::future::pending::<()>().await; }
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
            _ = tick.tick() => {
                now = utc_now()?;
                if let Err(error) = worker.poll(now) { worker.notices.send(Notice::Error(error.to_string())); }
                let drive_ready = worker.drive_status.as_ref().is_some_and(|status| {
                    matches!(*status.borrow(), Status::Conectada | Status::Pendiente)
                });
                if worker.config.sync.enabled && drive_ready && sync_task.is_none() {
                    match worker.db.pending_sync() {
                        Ok(Some(pending)) if pending.retry_at <= now => sync_tick.reset_immediately(),
                        Err(error) => worker.notices.send(Notice::Error(format!("Cola de Drive: {error}"))),
                        _ => {}
                    }
                }
            }
            _ = sync_tick.tick() => {
                if worker.config.sync.enabled && sync_task.is_none() {
                    if let Some(drive) = worker.drive.clone() {
                        sync_task = Some(tokio::spawn(async move { drive.sync_once().await }));
                    }
                }
            }
            result = async {
                if let Some(task) = &mut sync_task { Some(task.await) }
                else { std::future::pending().await }
            } => {
                sync_task = None;
                match result {
                    Some(Ok(Ok(true))) => {
                        quick_retry_used = false;
                        now = utc_now()?;
                        if let Err(error) = worker.refresh_synced_catalog() {
                            worker.notices.send(Notice::Error(format!("Catálogo de Drive: {error}")));
                        }
                        if let Err(error) = worker.refresh(false, now) {
                            worker.notices.send(Notice::Error(format!("Drive: {error}")));
                        } else if std::mem::take(&mut report_sync) {
                            worker.notice(format!("Drive sincronizado · {} cuentas", worker.villages.len()));
                        }
                    }
                    Some(Ok(Err(error))) => {
                        if matches!(error, cokencio_storage::Error::Network { .. })
                            && !quick_retry_used
                            && worker.config.sync.enabled
                        {
                            quick_retry_used = true;
                            sync_tick.reset_after(Duration::from_secs(10));
                        }
                        if matches!(error, cokencio_storage::Error::DriveHttp { .. }) {
                            eprintln!("Drive: {error}");
                        }
                        worker.notices.send(Notice::Error(format!("Drive: {error}")));
                    }
                    Some(Err(error)) => worker.notices.send(Notice::Error(format!("Drive: {error}"))),
                    _ => {}
                }
            }
            event = jobs.recv() => {
                match event {
                    Some(JobEvent::DriveFinished(result)) => {
                        let cancelled = worker.drive_cancel.take().is_some_and(|state| *state.borrow());
                        match result {
                            Ok(true) if cancelled => {
                                if let Err(error) = worker.command(Command::DisconnectDrive, now).await {
                                    worker.notices.send(Notice::Error(error.to_string()));
                                }
                            }
                            Ok(true) => {
                                quick_retry_used = false;
                                worker.config.sync.enabled = true;
                                worker.files.save_config(&worker.config)?;
                                worker.drive_sync_requested = true;
                            }
                            Ok(false) => worker.notice("Conexión con Google cancelada"),
                            Err(error) if !cancelled => worker.notices.send(Notice::Error(error.to_string())),
                            Err(_) => {}
                        }
                    }
                    Some(JobEvent::DriveDisconnected(Ok(()))) => {
                        worker.drive_disconnecting = false;
                        worker.config.sync.enabled = false;
                        worker.files.save_config(&worker.config)?;
                    }
                    Some(JobEvent::DriveDisconnected(Err(error))) => {
                        worker.drive_disconnecting = false;
                        worker.notices.send(Notice::Error(error.to_string()));
                    }
                    None => break,
                }
            }
        }
        if std::mem::take(&mut worker.drive_sync_requested) {
            report_sync = true;
            sync_tick.reset_immediately();
        }
        snapshot.send_replace(Some(Arc::new(worker.snapshot(now))));
        (worker.notices.repaint)();
    }
    worker.watch_stop.send_replace(true);
    Ok(())
}

fn hero_table(
    accounts: &[Account],
    catalog: &Catalog,
    rules: &Rules,
    action_color: &str,
) -> Result<(String, String)> {
    use std::fmt::Write as _;
    let mut text = String::from("Cuenta\tAyuntamiento\tHéroe\tNivel\tMáximo\tRestan\n");
    let mut html = String::from("<table><tr><th>Cuenta</th><th>Ayuntamiento</th><th>Héroe</th><th>Nivel</th><th>Máximo</th><th>Restan</th></tr>");
    for account in accounts {
        if let Some((town_hall, heroes)) = hero_progress(&account.capture, rules)? {
            for hero in heroes {
                let name = display_name(catalog, hero.id);
                let clean = |value: &str| value.replace(['\t', '\r', '\n'], " ");
                let color = rules
                    .hero_town_hall_colors
                    .get(&town_hall)
                    .map_or("inherit", |value| css_color(value));
                let completed = if hero.difference == 0 {
                    css_color(action_color)
                } else {
                    "inherit"
                };
                let _ = writeln!(
                    text,
                    "{}\t{}\t{}\t{}\t{}\t{}",
                    clean(account.display_name()),
                    town_hall.0,
                    clean(&name),
                    hero.current.0,
                    hero.maximum.0,
                    hero.difference
                );
                let _ = write!(html, "<tr><td>{}</td><td style=\"color:{color}\">{}</td><td>{}</td><td style=\"color:{completed}\">{}</td><td>{}</td><td>{}</td></tr>",
                    html_escape(account.display_name()), town_hall.0, html_escape(&name), hero.current.0, hero.maximum.0, hero.difference);
            }
        }
    }
    html.push_str("</table>");
    Ok((text, html))
}

fn css_color(value: &str) -> &str {
    if value
        .as_bytes()
        .split_first()
        .is_some_and(|(prefix, digits)| {
            *prefix == b'#' && digits.len() == 6 && digits.iter().all(u8::is_ascii_hexdigit)
        })
    {
        value
    } else {
        "inherit"
    }
}

fn html_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub fn duration_text(ms: u64) -> String {
    let seconds = ms / 1_000;
    let minutes = seconds / 60;
    let hours = minutes / 60;
    let days = hours / 24;
    if days > 0 {
        format!("{days:02}d {:02}h", hours % 24)
    } else if hours > 0 {
        format!("{hours:02}h {:02}m", minutes % 60)
    } else if minutes > 0 {
        format!("{minutes:02}m {:02}s", seconds % 60)
    } else {
        format!("{seconds:02}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn google_desktop_registration_uses_only_installed_credentials() {
        let client = DesktopOAuthClient::parse(br#"{"installed":{"client_id":"test.apps.googleusercontent.com","client_secret":"test-secret","token_uri":"https://example.test/ignored"}}"#)
            .expect("desktop client");
        assert_eq!(client.id, "test.apps.googleusercontent.com");
        assert_eq!(
            client.secret.as_deref().map(String::as_str),
            Some("test-secret")
        );
        assert!(DesktopOAuthClient::parse(
            br#"{"web":{"client_id":"test.apps.googleusercontent.com"}}"#
        )
        .is_err());
    }

    #[test]
    fn speech_only_for_an_isolated_audible_alert() {
        let config: Config =
            serde_json::from_str(include_str!("../../../defaults/config.example.json"))
                .expect("valid defaults");
        let now = UnixMillis(10_000);
        let alert = |account, scheduled| Alert {
            scheduled,
            target: AlertTarget {
                account: Tag::new(account).expect("account tag"),
                element: String::new(),
                source: AlertSource::Forge,
                due: scheduled,
            },
            tone: Tone::Auxiliary,
            warning_minutes: None,
        };
        let current = alert("A", now);
        let next = alert("B", UnixMillis(11_500));
        let schedule = [current.clone(), next.clone()].into_iter().collect();
        let single = std::slice::from_ref(&current);
        let muted = BTreeSet::new();
        assert!(isolated_alert(
            single,
            &BTreeSet::new(),
            now,
            None,
            &config,
            &muted
        ));
        assert!(!isolated_alert(
            single, &schedule, now, None, &config, &muted
        ));
        assert!(!isolated_alert(
            single,
            &BTreeSet::new(),
            now,
            Some(UnixMillis(8_500)),
            &config,
            &muted
        ));
        assert!(!isolated_alert(
            &[current.clone(), next.clone()],
            &schedule,
            now,
            None,
            &config,
            &muted
        ));
        assert!(isolated_alert(
            single,
            &schedule,
            now,
            None,
            &config,
            &[next.target.account].into_iter().collect()
        ));
    }

    #[test]
    fn duration_preserves_at_most_two_truncated_units() {
        assert_eq!(duration_text(3_661_999), "01h 01m");
        assert_eq!(duration_text(180_999), "03m 00s");
        assert_eq!(duration_text(90_061_000), "01d 01h");
        assert_eq!(duration_text(14_400_000), "04h 00m");
        assert_eq!(duration_text(8_640_000_000), "100d 00h");
    }

    #[test]
    fn hero_export_contains_plain_text_and_escapes_account_html() {
        let rules: Rules =
            serde_json::from_str(include_str!("../../../defaults/reglas_juego.json"))
                .expect("reglas válidas");
        let capture = serde_json::from_value(serde_json::json!({
            "tag": "A", "timestamp": 100, "name": "<Casa>\tNorte",
            "buildings": [{"data": rules.town_hall.0, "lvl": 18}],
        }))
        .expect("captura válida");
        let accounts = [Account {
            capture,
            metadata: Default::default(),
        }];
        let (tsv, html) =
            hero_table(&accounts, &Catalog::new(), &rules, "#10B981").expect("exportación");
        assert!(tsv.contains("<Casa> Norte\t18\t"));
        assert!(html.contains("&lt;Casa&gt;"));
        assert!(html.contains("<table>"));
        assert!(html.contains("color:#996500"));
    }
}
