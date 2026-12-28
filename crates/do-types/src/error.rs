//! Structured errors with stable codes, crossing the IPC boundary unchanged.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Stable machine-readable error codes. Adding a variant is backwards compatible;
/// renaming or removing one is a breaking IPC change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "error.ts")]
pub enum ErrorCode {
    /// The requested feature exists in the format but not in the bundled engine.
    UnsupportedByEngine,
    /// The requested feature is not part of the format at all.
    UnsupportedByFormat,
    /// Input file could not be recognised as a supported format.
    UnrecognizedInput,
    /// The input variant (e.g. CMYK JPEG 2000, 32-bit float TIFF) is not decodable here.
    UnsupportedVariant,
    /// Input is malformed or truncated.
    MalformedInput,
    /// A resource limit (dimensions, samples, frames, memory, disk, runtime) was exceeded.
    LimitExceeded,
    /// Parameters are individually valid but mutually incompatible.
    IncompatibleParameters,
    /// A parameter is out of the engine's valid range.
    ParameterOutOfRange,
    /// A lossless contract cannot be honoured with the requested operations.
    LosslessContractViolation,
    /// A preflight rule blocked writing (collision, reserved name, traversal, …).
    PreflightRejected,
    /// The path is not inside an authorised source or output root.
    Unauthorized,
    /// I/O failure (permission, disk full, device error).
    Io,
    /// Disk full during write.
    DiskFull,
    /// The operation was cancelled.
    Canceled,
    /// A managed worker or helper process crashed or exited abnormally.
    WorkerCrashed,
    /// A managed helper reported a non-zero exit.
    HelperFailed,
    /// Worker protocol mismatch or corrupt frame.
    ProtocolError,
    /// Output verification failed (digest mismatch, sample mismatch, unreadable output).
    VerificationFailed,
    /// The target search could not satisfy the constraints.
    TargetInfeasible,
    /// Persisted data (preset/project/journal) is invalid or from an unknown version.
    InvalidPersistedData,
    /// A referenced source file is missing or changed since it was recorded.
    SourceChanged,
    /// Catch-all for programming errors that should never surface; includes detail.
    Internal,
}

/// Error type carried by every fallible IPC operation and worker response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, thiserror::Error)]
#[ts(export, export_to = "error.ts")]
#[error("{code:?}: {message}")]
pub struct DoError {
    /// Stable code.
    pub code: ErrorCode,
    /// Short user-facing message, already phrased for display.
    pub message: String,
    /// Optional diagnostic detail (engine stderr, path, parameter name…). Never shown
    /// without user action, may be long.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Optional actionable suggestion ("Choose PNG or JPEG XL to keep 16-bit samples").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
}

impl DoError {
    /// Construct an error with code and message.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            detail: None,
            suggestion: None,
        }
    }
    /// Attach diagnostic detail.
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
    /// Attach a suggestion.
    pub fn with_suggestion(mut self, s: impl Into<String>) -> Self {
        self.suggestion = Some(s.into());
        self
    }
    /// Shorthand for an internal error.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }
    /// Shorthand for an I/O error.
    pub fn io(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Io, message)
    }
    /// Shorthand for cancellation.
    pub fn canceled() -> Self {
        Self::new(ErrorCode::Canceled, "Operation cancelled")
    }
}

impl From<std::io::Error> for DoError {
    fn from(e: std::io::Error) -> Self {
        let code = match e.kind() {
            std::io::ErrorKind::PermissionDenied => ErrorCode::Io,
            std::io::ErrorKind::StorageFull => ErrorCode::DiskFull,
            _ => ErrorCode::Io,
        };
        DoError::new(code, e.to_string())
    }
}

impl From<serde_json::Error> for DoError {
    fn from(e: serde_json::Error) -> Self {
        DoError::new(ErrorCode::InvalidPersistedData, e.to_string())
    }
}

/// Result alias used throughout the workspace.
pub type DoResult<T> = Result<T, DoError>;
