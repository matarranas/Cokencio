mod alerts;
mod audit;
mod capture;
mod clock;
mod state;

pub use alerts::*;
pub use audit::*;
pub use capture::*;
pub use clock::*;
pub use state::*;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DomainError {
    #[error("invalid capture: {0}")]
    Capture(&'static str),
    #[error("invalid capture at {field}: {reason}")]
    CaptureField { field: String, reason: String },
    #[error("invalid rules: {0}")]
    Rules(&'static str),
    #[error("capture timestamp must increase")]
    StaleCapture,
    #[error("numeric range exceeded")]
    Overflow,
    #[error("invalid quick timer")]
    QuickTimer,
    #[error("inventory correction exceeds available copies")]
    Inventory,
    #[error("invalid maintenance interval")]
    Maintenance,
    #[error("account or task does not exist")]
    Missing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UnixMillis(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GameId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Level(pub u32);

#[cfg(test)]
mod tests;
