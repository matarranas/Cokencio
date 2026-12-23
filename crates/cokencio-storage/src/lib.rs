mod database;
pub mod drive;
mod files;
pub mod ingest;

pub use database::*;
pub use files::*;

use cokencio_domain::UnixMillis;
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Domain(#[from] cokencio_domain::DomainError),
    #[error("unsupported storage schema {0}")]
    Schema(i64),
    #[error("invalid storage data: {0}")]
    Invalid(&'static str),
    #[error("legacy migration has already run")]
    AlreadyMigrated,
    #[error("capture is older than or equal to the saved capture")]
    Stale,
    #[error("blocking worker failed: {0}")]
    Worker(#[from] tokio::task::JoinError),
    #[error("ingestion queue is closed")]
    Closed,
    #[error("El almacén de credenciales no está disponible")]
    Vault,
    #[error("Google Drive aún no está vinculado")]
    Unlinked,
    #[error("Google requiere autorización o denegó el permiso")]
    Permission,
    #[error("No se completó la autorización en Google. Puedes iniciar un nuevo intento.")]
    AuthorizationTimeout,
    #[error("{operation}: {reason}")]
    Network {
        operation: &'static str,
        reason: &'static str,
    },
    #[error("El respaldo cambió en Drive. Cokencio volverá a intentarlo.")]
    Conflict,
    #[error("Google devolvió HTTP {0}")]
    Http(u16),
    #[error("{operation}: Google devolvió HTTP {status}{reason}")]
    DriveHttp {
        operation: &'static str,
        status: u16,
        reason: String,
    },
}

pub fn utc_now() -> Result<UnixMillis> {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Invalid("system clock before Unix epoch"))?;
    Ok(UnixMillis(i64::try_from(time.as_millis()).map_err(
        |_| Error::Invalid("system clock out of range"),
    )?))
}
