//! Output location, naming and collision policies.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Where outputs go.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export, export_to = "output.ts")]
pub enum OutputLocation {
    /// Next to the source, as a derivative file (never overwriting unless policy says so).
    #[default]
    SameFolder,
    /// A chosen folder (opaque handle from the folder picker).
    Folder {
        /// Output root handle.
        root: String,
        /// Preserve the relative hierarchy below the scanned source root.
        preserve_hierarchy: bool,
    },
}

/// Collision policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "output.ts")]
pub enum CollisionPolicy {
    /// Skip the item.
    #[default]
    Skip,
    /// Rename with a numeric suffix.
    Rename,
    /// Overwrite (explicit; requires a confirmed summary of affected files).
    Overwrite,
    /// Move the existing file to a `.bak` backup then write.
    Backup,
}

/// Naming template. Tokens: `{name}` `{ext}` `{format}` `{index}` `{width}` `{height}`
/// `{date:FORMAT}` `{counter:N}` `{quality}` `{parent}`. Validated before use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "output.ts")]
pub struct NamingTemplate {
    /// Template string.
    pub template: String,
}

impl Default for NamingTemplate {
    fn default() -> Self {
        Self {
            template: "{name}.{ext}".into(),
        }
    }
}

/// Output settings for a batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, Default)]
#[ts(export, export_to = "output.ts")]
pub struct OutputSettings {
    /// Location.
    pub location: OutputLocation,
    /// Naming.
    pub naming: NamingTemplate,
    /// Collision policy.
    pub collision: CollisionPolicy,
    /// Preserve source modification time where the platform allows.
    pub preserve_mtime: bool,
}

/// One preflight issue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "output.ts")]
pub struct PreflightIssue {
    /// Item affected.
    pub item_id: String,
    /// Severity.
    pub severity: PreflightSeverity,
    /// Stable code (see docs/user/preflight.md).
    pub code: String,
    /// Message.
    pub message: String,
    /// Planned output path (display form).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_path: Option<String>,
}

/// Preflight severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "output.ts")]
pub enum PreflightSeverity {
    /// Blocks the item.
    Error,
    /// Proceeds with a note.
    Warning,
    /// Informational.
    Info,
}

/// Preflight result for a whole batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, Default)]
#[ts(export, export_to = "output.ts")]
pub struct PreflightReport {
    /// Issues.
    pub issues: Vec<PreflightIssue>,
    /// Files that would be overwritten under the selected policy (explicit list for confirmation).
    pub overwrites: Vec<String>,
    /// Planned outputs per item id (display paths).
    pub planned_outputs: Vec<(String, String)>,
}
