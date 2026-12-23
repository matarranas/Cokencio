mod oauth;

pub use oauth::{Authorization, OAuthClient, TokenVault};

#[cfg(any(target_os = "windows", target_os = "linux"))]
pub use oauth::NativeVault;

use crate::{
    database::{merge_catalog, SyncCatalog},
    utc_now, Database, Error, Result,
};
use cokencio_domain::{Account, Rules, Tag};
use reqwest::{header, Client, Response, Url};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::{watch, Mutex};

const LEGACY_FILE_NAME: &str = "cokencio_sync.json";
const DEVICE_FILE_NAME: &str = "cokencio_sync_device.json";
const WRITER_PROPERTY: &str = "cokencioWriter";
const FILES: &str = "https://www.googleapis.com/drive/v3/files";
const UPLOAD: &str = "https://www.googleapis.com/upload/drive/v3/files";
const REMOTE_FORMAT: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Conectando,
    Sincronizando,
    Conectada,
    Pendiente,
    Offline,
    ErrorPermisos,
}

#[derive(Debug, Serialize, Deserialize)]
struct RemoteState {
    format: u32,
    accounts: Vec<Account>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    catalog: SyncCatalog,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FilePage {
    #[serde(default)]
    files: Vec<DriveFile>,
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DriveFile {
    id: String,
    name: String,
    #[serde(default)]
    app_properties: BTreeMap<String, String>,
}

struct RemoteFile {
    file: DriveFile,
    accounts: Vec<Account>,
    catalog: SyncCatalog,
}

pub struct DriveSync {
    http: Client,
    oauth: Arc<OAuthClient>,
    database: PathBuf,
    rules: Arc<Rules>,
    writer: String,
    status: watch::Sender<Status>,
    flight: Mutex<()>,
    enabled: AtomicBool,
}

impl DriveSync {
    pub fn new(database: PathBuf, rules: Arc<Rules>, oauth: Arc<OAuthClient>) -> Result<Self> {
        let writer = Database::open(&database)?.sync_writer(&oauth::random_string()?)?;
        let http = Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|error| network_error("Preparar conexión con Drive", &error))?;
        let (status, _) = watch::channel(Status::Offline);
        Ok(Self {
            http,
            oauth,
            database,
            rules,
            writer,
            status,
            flight: Mutex::new(()),
            enabled: AtomicBool::new(true),
        })
    }

    pub fn status(&self) -> watch::Receiver<Status> {
        self.status.subscribe()
    }

    pub async fn connect(&self, authorization: Authorization, callback: &Url) -> Result<()> {
        let _flight = self.flight.lock().await;
        self.status.send_replace(Status::Conectando);
        let result = async {
            self.oauth.finish(authorization, callback).await?;
            self.request_upload().await?;
            Ok(())
        }
        .await;
        if result.is_ok() {
            self.enabled.store(true, Ordering::Relaxed);
        }
        self.update_status(&result);
        result
    }

    #[cfg(any(target_os = "windows", target_os = "linux"))]
    pub async fn connect_desktop(
        &self,
        open_browser: impl FnOnce(&Url) -> Result<()>,
        cancel: impl std::future::Future<Output = ()>,
    ) -> Result<bool> {
        let _flight = self.flight.lock().await;
        let previous = self.status.send_replace(Status::Conectando);
        match self
            .oauth
            .authorize_desktop_until(open_browser, cancel)
            .await
        {
            Ok(false) => {
                self.status.send_replace(previous);
                Ok(false)
            }
            Ok(true) => {
                self.enabled.store(true, Ordering::Relaxed);
                let result = self.request_upload().await;
                self.update_status(&result);
                result.map(|()| true)
            }
            Err(error) => {
                let result = Err(error);
                self.update_status(&result);
                result.map(|()| false)
            }
        }
    }

    pub async fn disconnect(&self) -> Result<()> {
        let _flight = self.flight.lock().await;
        self.oauth.disconnect().await?;
        self.enabled.store(false, Ordering::Relaxed);
        self.status.send_replace(Status::Offline);
        Ok(())
    }

    /// Schedules a retry without discarding changes already waiting in SQLite.
    pub async fn request_upload(&self) -> Result<()> {
        let path = self.database.clone();
        tokio::task::spawn_blocking(move || Database::open(path)?.request_sync()).await?
    }

    /// Polls Drive even without local edits and respects persisted retry deadlines.
    pub async fn run(&self, cadence: Duration, mut shutdown: watch::Receiver<bool>) -> Result<()> {
        if cadence.is_zero() {
            return Err(Error::Invalid(
                "el intervalo de sincronización debe ser positivo",
            ));
        }
        let mut ticks = tokio::time::interval(cadence);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            if *shutdown.borrow() {
                return Ok(());
            }
            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() { return Ok(()); }
                }
                _ = ticks.tick() => { let _ = self.sync_once().await; }
            }
        }
    }

    pub async fn sync_once(&self) -> Result<bool> {
        let _flight = self.flight.lock().await;
        if !self.enabled.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let path = self.database.clone();
        let pending =
            tokio::task::spawn_blocking(move || Database::open(path)?.pending_sync()).await??;
        let now = utc_now()?;
        if pending.is_some_and(|entry| entry.retry_at > now) {
            return Ok(false);
        }
        let mut generation = pending.map(|entry| entry.generation);
        let result = self.sync_inner(&mut generation).await;
        if matches!(result, Err(Error::Permission)) {
            self.oauth.forget_access_token().await;
        }
        self.update_status(&result);
        if matches!(result, Err(Error::Unlinked)) {
            self.enabled.store(false, Ordering::Relaxed);
            return Ok(false);
        }
        if result.is_err() {
            if let Some(generation) = generation {
                let path = self.database.clone();
                let now = utc_now()?;
                tokio::task::spawn_blocking(move || {
                    Database::open(path)?.defer_sync(generation, now)
                })
                .await??;
            }
        }
        if matches!(result, Err(Error::Conflict)) && pending.is_none_or(|state| state.attempts < 3)
        {
            return Ok(false);
        }
        result.map(|()| true)
    }

    fn update_status(&self, result: &Result<()>) {
        let status = match result {
            Ok(()) => Status::Conectada,
            Err(Error::Conflict) => Status::Pendiente,
            Err(Error::Permission | Error::Vault) => Status::ErrorPermisos,
            Err(_) => Status::Offline,
        };
        self.status
            .send_if_modified(|current| std::mem::replace(current, status) != status);
    }

    async fn sync_inner(&self, generation: &mut Option<i64>) -> Result<()> {
        let token = self.oauth.access_token().await?;
        let files = self.download(token.as_str()).await?;
        // Cada instalación escribe solo su archivo. La lectura fusiona
        // todos los archivos, incluido el respaldo del formato anterior.
        let own_file = files
            .iter()
            .filter(|backup| {
                backup.file.name == DEVICE_FILE_NAME
                    && backup.file.app_properties.get(WRITER_PROPERTY) == Some(&self.writer)
            })
            .min_by_key(|backup| &backup.file.id)
            .map(|backup| backup.file.id.as_str());
        let mut merged: BTreeMap<Tag, Account> = BTreeMap::new();
        let mut catalog = SyncCatalog::new();
        for account in files.iter().flat_map(|file| &file.accounts) {
            let tag = account.capture.tag();
            let account = match merged.get(tag) {
                Some(previous) => previous.merge(account)?,
                None => account.clone(),
            };
            merged.insert(tag.clone(), account);
        }
        for file in &files {
            merge_catalog(&mut catalog, &file.catalog, &self.rules);
        }
        let path = self.database.clone();
        let rules = self.rules.clone();
        let remote: Vec<_> = merged.into_values().collect();
        let (revision, accounts, catalog, changed) = tokio::task::spawn_blocking(move || {
            let (revision, accounts, names) =
                Database::open(path)?.merge_drive_data(&remote, &catalog, &rules)?;
            let changed = accounts != remote || names != catalog;
            Ok::<_, Error>((revision, accounts, names, changed))
        })
        .await??;
        *generation = Some(revision);
        if changed {
            self.status.send_replace(Status::Sincronizando);
            let path = self.database.clone();
            tokio::task::spawn_blocking(move || {
                Database::open(path)?.ensure_sync_pending(revision)
            })
            .await??;
            self.upload(
                token.as_str(),
                own_file,
                RemoteState {
                    format: REMOTE_FORMAT,
                    accounts,
                    catalog,
                },
            )
            .await?;
        }
        let path = self.database.clone();
        tokio::task::spawn_blocking(move || Database::open(path)?.acknowledge_sync(revision))
            .await?
    }

    async fn download(&self, token: &str) -> Result<Vec<RemoteFile>> {
        let mut next = None;
        let mut files = Vec::new();
        loop {
            let mut request = self.http.get(FILES).bearer_auth(token).query(&[
                ("spaces", "appDataFolder"),
                ("q", &format!("(name = '{LEGACY_FILE_NAME}' or name = '{DEVICE_FILE_NAME}') and trashed = false")),
                ("fields", "nextPageToken,files(id,name,appProperties)"),
                ("pageSize", "100"),
            ]);
            if let Some(page) = &next {
                request = request.query(&[("pageToken", page)]);
            }
            let response = drive_response(
                request
                    .send()
                    .await
                    .map_err(|error| network_error("Listar archivos de Drive", &error))?,
                "Listar archivos",
            )
            .await?;
            let page: FilePage = response
                .json()
                .await
                .map_err(|error| network_error("Leer el listado de Drive", &error))?;
            for file in page.files {
                let url = file_url(FILES, &file.id)?;
                let response = drive_response(
                    self.http
                        .get(url)
                        .bearer_auth(token)
                        .query(&[("alt", "media")])
                        .send()
                        .await
                        .map_err(|error| network_error("Descargar el respaldo de Drive", &error))?,
                    "Leer el respaldo",
                )
                .await?;
                let state: RemoteState = response
                    .json()
                    .await
                    .map_err(|error| network_error("Leer el respaldo de Drive", &error))?;
                if state.format != REMOTE_FORMAT {
                    return Err(Error::Schema(i64::from(state.format)));
                }
                files.push(RemoteFile {
                    file,
                    accounts: state.accounts,
                    catalog: state.catalog,
                });
            }
            next = page.next_page_token;
            if next.is_none() {
                return Ok(files);
            }
        }
    }

    async fn upload(&self, token: &str, file: Option<&str>, state: RemoteState) -> Result<()> {
        let json = serde_json::to_string(&state)?;
        let request = if let Some(file) = file {
            self.http
                .patch(file_url(UPLOAD, file)?)
                .query(&[("uploadType", "media")])
                .header(header::CONTENT_TYPE, "application/json")
                .body(json)
        } else {
            let boundary = oauth::random_string()?;
            self.http
                .post(UPLOAD)
                .query(&[("uploadType", "multipart")])
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/related; boundary={boundary}"),
                )
                .body(new_sync_file_body(&boundary, &json, &self.writer))
        };
        let operation = if file.is_some() {
            "Actualizar el respaldo"
        } else {
            "Crear el respaldo"
        };
        drive_response(
            request
                .bearer_auth(token)
                .send()
                .await
                .map_err(|error| network_error(operation, &error))?,
            operation,
        )
        .await?;
        Ok(())
    }
}

fn network_error(operation: &'static str, error: &reqwest::Error) -> Error {
    let reason = if error.is_timeout() {
        "Google tardó demasiado en responder"
    } else if error.is_connect() {
        "No se pudo establecer conexión con Google"
    } else if error.is_decode() {
        "Google devolvió una respuesta con un formato inesperado"
    } else if error.is_body() {
        "Se interrumpió la lectura de la respuesta de Google"
    } else {
        "Falló la comunicación con Google"
    };
    Error::Network { operation, reason }
}

fn new_sync_file_body(boundary: &str, json: &str, writer: &str) -> String {
    let metadata = serde_json::json!({
        "name": DEVICE_FILE_NAME, "parents": ["appDataFolder"], "mimeType": "application/json",
        "appProperties": {WRITER_PROPERTY: writer}
    });
    format!(
        "--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{metadata}\r\n\
         --{boundary}\r\nContent-Type: application/json\r\n\r\n{json}\r\n\
         --{boundary}--\r\n"
    )
}

async fn drive_response(response: Response, operation: &'static str) -> Result<Response> {
    let status = response.status().as_u16();
    if matches!(status, 200..=299 | 401 | 403 | 404 | 409 | 412) {
        return successful(response);
    }
    #[derive(Deserialize)]
    struct GoogleError {
        error: GoogleErrorDetails,
    }
    #[derive(Deserialize)]
    struct GoogleErrorDetails {
        #[serde(default)]
        errors: Vec<GoogleReason>,
    }
    #[derive(Deserialize)]
    struct GoogleReason {
        reason: String,
    }
    let reason = response
        .json::<GoogleError>()
        .await
        .ok()
        .and_then(|body| body.error.errors.into_iter().next())
        .map(|item| item.reason)
        .filter(|reason| {
            !reason.is_empty()
                && reason.len() <= 64
                && reason
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        })
        .map_or_else(String::new, |reason| format!(" ({reason})"));
    Err(Error::DriveHttp {
        operation,
        status,
        reason,
    })
}

fn file_url(base: &str, id: &str) -> Result<Url> {
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(Error::Invalid("identificador de archivo de Drive inválido"));
    }
    Url::parse(&format!("{base}/{id}")).map_err(|_| Error::Invalid("URL de Drive inválida"))
}

pub(super) fn successful(response: Response) -> Result<Response> {
    match response.status().as_u16() {
        200..=299 => Ok(response),
        401 | 403 => Err(Error::Permission),
        404 | 409 | 412 => Err(Error::Conflict),
        status => Err(Error::Http(status)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_writer_survives_restart_and_is_local_to_each_database() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let path = first.path().join("test.sqlite");
        let writer = |path, candidate| {
            Database::open(path)
                .unwrap()
                .sync_writer(candidate)
                .unwrap()
        };
        assert_eq!(writer(path.clone(), "first"), "first");
        assert_eq!(writer(path, "restart"), "first");
        assert_eq!(
            writer(second.path().join("test.sqlite"), "second"),
            "second"
        );
    }

    #[test]
    fn installed_catalog_aliases_follow_the_same_drive_backup_across_devices() {
        use cokencio_domain::{Catalog, GameId, UnixMillis};
        let rules: Rules =
            serde_json::from_str(include_str!("../../../../defaults/reglas_juego.json")).unwrap();
        let id = GameId(1_000_001);
        let base = Catalog::from([(id, "Nombre de plantilla".to_owned())]);
        let first_catalog = Catalog::from([(id, "Nombre en Fedora".to_owned())]);
        let directory = tempfile::tempdir().unwrap();
        let mut first = Database::open(directory.path().join("fedora.sqlite")).unwrap();
        let mut second = Database::open(directory.path().join("windows.sqlite")).unwrap();
        first
            .remember_catalog(&first_catalog, &base, &rules)
            .unwrap();
        second.remember_catalog(&base, &base, &rules).unwrap();
        assert!(first.pending_sync().unwrap().is_some());
        assert!(second.pending_sync().unwrap().is_none());
        let (_, _, sent) = first
            .merge_drive_data(&[], &SyncCatalog::new(), &rules)
            .unwrap();
        let encoded = serde_json::to_string(&RemoteState {
            format: REMOTE_FORMAT,
            accounts: vec![],
            catalog: sent,
        })
        .unwrap();
        let received: RemoteState = serde_json::from_str(&encoded).unwrap();
        second
            .merge_drive_data(&received.accounts, &received.catalog, &rules)
            .unwrap();
        let mut shown = base.clone();
        second.apply_synced_catalog(&mut shown, &rules).unwrap();
        assert_eq!(shown, first_catalog);
        let renamed = Catalog::from([(id, "Nombre en Windows".to_owned())]);
        second
            .edit_catalog(&shown, &renamed, UnixMillis(100), &rules)
            .unwrap();
        let (_, _, edited) = second
            .merge_drive_data(&[], &SyncCatalog::new(), &rules)
            .unwrap();
        first.merge_drive_data(&[], &edited, &rules).unwrap();
        first.apply_synced_catalog(&mut shown, &rules).unwrap();
        assert_eq!(shown, renamed);
    }

    #[test]
    fn new_drive_backup_has_two_unindented_mime_parts() {
        let body = new_sync_file_body("cokencio", r#"{"format":1,"accounts":[]}"#, "installation");
        let parts: Vec<_> = body.split("--cokencio").collect();
        assert_eq!(parts.len(), 4);
        assert_eq!(parts[0], "");
        let (metadata_header, metadata) = parts[1].split_once("\r\n\r\n").expect("metadata part");
        assert_eq!(
            metadata_header,
            "\r\nContent-Type: application/json; charset=UTF-8"
        );
        let metadata: serde_json::Value = serde_json::from_str(metadata).expect("metadata");
        assert_eq!(metadata["parents"], serde_json::json!(["appDataFolder"]));
        assert_eq!(metadata["appProperties"][WRITER_PROPERTY], "installation");
        assert_eq!(
            parts[2],
            "\r\nContent-Type: application/json\r\n\r\n{\"format\":1,\"accounts\":[]}\r\n"
        );
        assert_eq!(parts[3], "--\r\n");
    }
}
