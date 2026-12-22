#[cfg(any(target_os = "linux", target_os = "windows"))]
mod inspect;
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub use inspect::inspect;

mod native;
mod runtime;
mod scenario;
mod view;

#[cfg(any(target_os = "linux", target_os = "windows"))]
pub use native::desktop::run;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Storage(#[from] cokencio_storage::Error),
    #[error(transparent)]
    Domain(#[from] cokencio_domain::DomainError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("interfaz gráfica: {0}")]
    Graphics(String),
    #[error("{0}")]
    Platform(String),
}

type Result<T> = std::result::Result<T, Error>;
