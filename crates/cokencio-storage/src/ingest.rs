use crate::{utc_now, Database, Error, Result};
use cokencio_domain::{Capture, Catalog, Rules, Tag, UnixMillis};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
    time::{self, MissedTickBehavior},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Clipboard,
    File(PathBuf),
    Manual,
}

#[derive(Debug, Clone)]
pub enum Event {
    Started {
        source: Source,
        tag: Tag,
    },
    Imported {
        source: Source,
        tag: Tag,
        captured_at: UnixMillis,
    },
    Rejected {
        source: Source,
        error: Arc<Error>,
    },
    Duplicate {
        source: Source,
        tag: Tag,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Progress {
    pub processing: bool,
    pub processed: u64,
    pub imported: u64,
}

#[derive(Clone)]
pub struct Queue {
    sender: mpsc::Sender<Job>,
    events: mpsc::UnboundedSender<Event>,
    progress: watch::Receiver<Progress>,
}

struct Job {
    input: Input,
    source: Source,
    handled: Option<oneshot::Sender<bool>>,
}

enum Input {
    Capture(Capture),
    Json(String),
}

impl Queue {
    pub async fn submit(&self, capture: Capture, source: Source) -> Result<()> {
        self.send(Input::Capture(capture), source, None).await
    }

    /// Queues text for parsing and validation. Its outcome is reported as an event.
    pub async fn submit_json(&self, json: String, source: Source) -> Result<()> {
        self.send(Input::Json(json), source, None).await
    }

    async fn handle_clipboard(&self, text: String) -> Result<bool> {
        let (handled, result) = oneshot::channel();
        self.send(Input::Json(text), Source::Clipboard, Some(handled))
            .await?;
        result.await.map_err(|_| Error::Closed)
    }

    async fn send(
        &self,
        input: Input,
        source: Source,
        handled: Option<oneshot::Sender<bool>>,
    ) -> Result<()> {
        self.sender
            .send(Job {
                input,
                source,
                handled,
            })
            .await
            .map_err(|_| Error::Closed)
    }

    pub fn progress(&self) -> watch::Receiver<Progress> {
        self.progress.clone()
    }

    fn reject(&self, source: Source, error: Error) {
        let _ = self.events.send(Event::Rejected {
            source,
            error: Arc::new(error),
        });
    }
}

/// A single FIFO commit worker preserves timestamp order for each account.
pub fn start(
    database: PathBuf,
    rules: Arc<Rules>,
    catalog: Arc<Catalog>,
    mut shutdown: watch::Receiver<bool>,
    events: mpsc::UnboundedSender<Event>,
) -> (Queue, JoinHandle<()>) {
    let (sender, mut receiver) = mpsc::channel::<Job>(64);
    let (progress_tx, progress) = watch::channel(Progress::default());
    let worker_events = events.clone();
    let worker = tokio::spawn(async move {
        let mut progress = Progress::default();
        let mut stopping = false;
        loop {
            if !stopping && *shutdown.borrow() {
                receiver.close();
                stopping = true;
            }
            let mut job = tokio::select! {
                biased;
                change = shutdown.changed(), if !stopping => {
                    if change.is_err() || *shutdown.borrow() {
                        receiver.close();
                        stopping = true;
                    }
                    continue;
                }
                job = receiver.recv() => match job { Some(job) => job, None => break },
            };
            progress.processing = true;
            progress_tx.send_replace(progress);
            let path = database.clone();
            let rules = rules.clone();
            let catalog = catalog.clone();
            let source = job.source.clone();
            let handled = job.handled.take();
            let events = worker_events.clone();
            let event = tokio::task::spawn_blocking(move || {
                import_job(job, &path, &rules, &catalog, &events)
            })
            .await
            .unwrap_or_else(|error| Event::Rejected {
                source,
                error: Arc::new(error.into()),
            });
            progress.processing = false;
            progress.processed = progress.processed.saturating_add(1);
            if matches!(&event, Event::Imported { .. }) {
                progress.imported = progress.imported.saturating_add(1);
            }
            progress_tx.send_replace(progress);
            if let Some(handled) = handled {
                let _ = handled.send(matches!(
                    &event,
                    Event::Imported { .. } | Event::Duplicate { .. }
                ));
            }
            let _ = worker_events.send(event);
        }
    });
    (
        Queue {
            sender,
            events,
            progress,
        },
        worker,
    )
}

fn import_job(
    job: Job,
    path: &Path,
    rules: &Rules,
    catalog: &Catalog,
    events: &mpsc::UnboundedSender<Event>,
) -> Event {
    let Job { input, source, .. } = job;
    let capture = match input {
        Input::Capture(capture) => Ok(capture),
        Input::Json(text) => {
            if text.trim_start_matches('\u{feff}').trim().is_empty() {
                Err(Error::Invalid("el texto JSON está vacío"))
            } else {
                crate::files::decode_json(text.as_bytes())
            }
        }
    };
    let capture = match capture {
        Ok(capture) => capture,
        Err(error) => {
            return Event::Rejected {
                source,
                error: Arc::new(error),
            }
        }
    };
    let tag = capture.tag().clone();
    let captured_at = capture.captured_at();
    let _ = events.send(Event::Started {
        source: source.clone(),
        tag: tag.clone(),
    });
    let result = utc_now()
        .and_then(|now| Database::open(path)?.import_capture(capture, rules, catalog, now));
    match result {
        Ok(_) => Event::Imported {
            source,
            tag,
            captured_at,
        },
        Err(Error::Stale) => Event::Duplicate { source, tag },
        Err(error) => Event::Rejected {
            source,
            error: Arc::new(error),
        },
    }
}

#[derive(Debug, Clone, Default)]
pub struct WatchSettings {
    pub enabled: bool,
    pub sync_folder: Option<PathBuf>,
}

impl From<&crate::Config> for WatchSettings {
    fn from(config: &crate::Config) -> Self {
        Self {
            enabled: config.auto_listen,
            sync_folder: config.import_folder.clone(),
        }
    }
}

/// The caller can provide a mobile clipboard or a test double.
pub trait Clipboard: Send + Sync + 'static {
    fn text(&self) -> io::Result<Option<String>>;

    fn capture_text(&self) -> io::Result<Option<String>> {
        Ok(self.text()?.filter(|text| text.starts_with(CAPTURE_PREFIX)))
    }

    fn revision(&self) -> Option<u32> {
        None
    }
}

const CAPTURE_PREFIX: &str = r#"{"tag"#;

#[cfg(any(target_os = "windows", target_os = "linux"))]
#[derive(Default)]
pub struct NativeClipboard(std::sync::Mutex<Option<arboard::Clipboard>>);

#[cfg(any(target_os = "windows", target_os = "linux"))]
impl Clipboard for NativeClipboard {
    fn text(&self) -> io::Result<Option<String>> {
        #[cfg(target_os = "linux")]
        if uses_wayland() {
            return wayland_clipboard_text(false);
        }
        let mut clipboard = self
            .0
            .lock()
            .map_err(|_| io::Error::other("clipboard lock poisoned"))?;
        if clipboard.is_none() {
            *clipboard = Some(arboard::Clipboard::new().map_err(io::Error::other)?);
        }
        let clipboard = clipboard
            .as_mut()
            .ok_or_else(|| io::Error::other("clipboard unavailable"))?;
        match clipboard.get_text() {
            Ok(text) => Ok(Some(text)),
            Err(arboard::Error::ContentNotAvailable) => Ok(None),
            Err(error) => Err(io::Error::other(error)),
        }
    }

    fn capture_text(&self) -> io::Result<Option<String>> {
        #[cfg(target_os = "linux")]
        if uses_wayland() {
            return wayland_clipboard_text(true);
        }
        Ok(self.text()?.filter(|text| text.starts_with(CAPTURE_PREFIX)))
    }

    #[cfg(target_os = "windows")]
    fn revision(&self) -> Option<u32> {
        #[link(name = "user32")]
        extern "system" {
            fn GetClipboardSequenceNumber() -> u32;
        }
        // This function accepts no arguments and returns zero when access is unavailable.
        let sequence = unsafe { GetClipboardSequenceNumber() };
        (sequence != 0).then_some(sequence)
    }
}

#[cfg(target_os = "linux")]
fn uses_wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|display| !display.is_empty())
        || std::env::var_os("WAYLAND_SOCKET").is_some()
}

#[cfg(target_os = "linux")]
fn wayland_clipboard_text(capture_only: bool) -> io::Result<Option<String>> {
    use std::{error::Error as _, io::Read as _};
    use wl_clipboard_rs::paste::{get_contents, ClipboardType, Error, MimeType, Seat};

    match get_contents(ClipboardType::Regular, Seat::Unspecified, MimeType::Text) {
        Ok((mut pipe, _)) => {
            let mut text = if capture_only {
                let mut bytes = [0; CAPTURE_PREFIX.len()];
                match pipe.read_exact(&mut bytes) {
                    Ok(()) if bytes == CAPTURE_PREFIX.as_bytes() => CAPTURE_PREFIX.to_owned(),
                    Ok(()) => return Ok(None),
                    Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
                    Err(error) => return Err(error),
                }
            } else {
                String::new()
            };
            pipe.read_to_string(&mut text)?;
            Ok(Some(text))
        }
        Err(Error::ClipboardEmpty | Error::NoMimeType) => Ok(None),
        Err(error) => {
            let reason = error
                .source()
                .map_or_else(|| error.to_string(), |cause| format!("{error}: {cause}"));
            Err(io::Error::other(reason))
        }
    }
}

pub fn watch_clipboard(
    clipboard: Arc<dyn Clipboard>,
    queue: Queue,
    settings: watch::Receiver<WatchSettings>,
    mut shutdown: watch::Receiver<bool>,
) -> (watch::Receiver<bool>, JoinHandle<()>) {
    let cadence = if cfg!(target_os = "windows") {
        500
    } else {
        1_000
    };
    let (automatic, status) = watch::channel(false);
    let watcher = tokio::spawn(async move {
        let mut timer = time::interval(Duration::from_millis(cadence));
        timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut previous = String::new();
        let mut previous_handled = false;
        let mut revision = None;
        loop {
            if *shutdown.borrow() {
                break;
            }
            tokio::select! {
                result = shutdown.changed() => {
                    if result.is_err() { break; }
                }
                _ = timer.tick() => {
                    if !settings.borrow().enabled {
                        revision = None;
                        automatic.send_if_modified(|handled| std::mem::replace(handled, false));
                        continue;
                    }
                    let current_revision = clipboard.revision();
                    if current_revision.is_some() && current_revision == revision {
                        continue;
                    }
                    let clipboard = clipboard.clone();
                    let mut read = tokio::task::spawn_blocking(move || clipboard.capture_text());
                    let result = match time::timeout(Duration::from_secs(3), &mut read).await {
                        Ok(result) => result,
                        Err(_) => {
                            automatic.send_if_modified(|handled| std::mem::replace(handled, false));
                            queue.reject(Source::Clipboard, io::Error::new(
                                io::ErrorKind::TimedOut, "La lectura del portapapeles superó 3 segundos."
                            ).into());
                            tokio::select! {
                                result = &mut read => result,
                                _ = shutdown.changed() => break,
                            }
                        }
                    };
                    if !settings.borrow().enabled {
                        revision = None;
                        automatic.send_if_modified(|handled| std::mem::replace(handled, false));
                        continue;
                    }
                    let ready = match result {
                        Ok(Ok(Some(text))) => {
                            revision = current_revision;
                            if text != previous {
                                previous.clone_from(&text);
                                match queue.handle_clipboard(text).await {
                                    Ok(handled) => previous_handled = handled,
                                    Err(_) => break,
                                }
                            }
                            previous_handled
                        }
                        Ok(Err(error)) => {
                            revision = None;
                            queue.reject(Source::Clipboard, error.into());
                            false
                        }
                        Err(error) => {
                            revision = None;
                            queue.reject(Source::Clipboard, error.into());
                            false
                        }
                        Ok(Ok(None)) => {
                            revision = current_revision;
                            true
                        }
                    };
                    automatic.send_if_modified(|status| std::mem::replace(status, ready) != ready);
                }
            }
        }
        automatic.send_if_modified(|handled| std::mem::replace(handled, false));
    });
    (status, watcher)
}

#[derive(Default)]
pub struct Scan {
    pub captures: Vec<(PathBuf, Capture)>,
    pub rejected: Vec<(PathBuf, Error)>,
}

pub async fn scan_folder(folder: &Path) -> Result<Scan> {
    let mut directory = tokio::fs::read_dir(folder).await?;
    let mut result = Scan::default();
    while let Some(entry) = directory.next_entry().await? {
        let path = entry.path();
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            continue;
        }
        match entry.file_type().await {
            Ok(kind) if kind.is_file() => {
                let capture = match tokio::fs::read(&path).await {
                    Ok(bytes) => crate::files::decode_json(&bytes),
                    Err(error) => Err(error.into()),
                };
                match capture {
                    Ok(capture) => result.captures.push((path, capture)),
                    Err(error) => result.rejected.push((path, error)),
                }
            }
            Ok(_) => {}
            Err(error) => result.rejected.push((path, error.into())),
        }
    }
    result.captures.sort_by(|left, right| {
        left.1
            .captured_at()
            .cmp(&right.1.captured_at())
            .then_with(|| left.0.cmp(&right.0))
    });
    Ok(result)
}

pub fn watch_folder(
    queue: Queue,
    settings: watch::Receiver<WatchSettings>,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut timer = time::interval(Duration::from_secs(10));
        timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            if *shutdown.borrow() {
                break;
            }
            tokio::select! {
                result = shutdown.changed() => {
                    if result.is_err() { break; }
                }
                _ = timer.tick() => {
                    let folder = {
                        let settings = settings.borrow();
                        if !settings.enabled { continue; }
                        settings.sync_folder.clone()
                    };
                    let Some(folder) = folder else { continue; };
                    match scan_folder(&folder).await {
                        Ok(scan) => {
                            for (path, error) in scan.rejected { queue.reject(Source::File(path), error); }
                            for (path, capture) in scan.captures {
                                if queue.submit(capture, Source::File(path)).await.is_err() { return; }
                            }
                        }
                        Err(error) => queue.reject(Source::File(folder), error),
                    }
                }
            }
        }
    })
}
