//! Queue, scanning, validation and application-settings payloads.
//!
//! These types were originally hand-written in `src/ipc/commands.ts`; they are defined
//! here so Rust remains the single source of truth for the IPC schema (ADR 0003).
//! Additive only.

use crate::error::DoError;
use crate::inspect::ImageInfo;
use crate::output::OutputSettings;
use crate::settings::ChangeSummary;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Queue entry as known to the backend. Absolute paths are never exposed: `display_path`
/// is for the UI only and is not accepted back as an authorisation token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "queue.ts")]
pub struct QueueItem {
    /// Stable opaque item id.
    pub id: String,
    /// File name for display.
    pub display_name: String,
    /// Full path for display only.
    pub display_path: String,
    /// File size in bytes at scan time.
    pub size: u64,
    /// Modification time in unix milliseconds at scan time.
    pub mtime_ms: u64,
    /// Set once inspected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info: Option<ImageInfo>,
    /// Scan-root handle this item came from (for hierarchy preservation).
    pub root: String,
}

/// Incremental scan events, emitted on the `scan://event` channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export, export_to = "queue.ts")]
pub enum ScanEvent {
    /// A batch of newly discovered items (bounded batch size).
    Found {
        /// Scan id.
        scan_id: String,
        /// Items.
        items: Vec<QueueItem>,
    },
    /// Running counters.
    Progress {
        /// Scan id.
        scan_id: String,
        /// Files examined.
        scanned: u64,
        /// Files skipped because an identical canonical path is already queued.
        skipped_duplicates: u64,
        /// Directory/file errors encountered (bounded logging).
        errors: u64,
    },
    /// The scan terminated.
    Finished {
        /// Scan id.
        scan_id: String,
        /// True if it stopped because of `scan_cancel`.
        canceled: bool,
    },
}

/// Result of validating settings against one source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "queue.ts")]
pub struct ValidationResult {
    /// Change summary.
    pub changes: ChangeSummary,
    /// Blocking errors.
    pub errors: Vec<DoError>,
    /// Non-blocking warnings.
    pub warnings: Vec<String>,
}

/// UI theme preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "queue.ts")]
pub enum ThemePreference {
    /// Follow the operating system.
    #[default]
    System,
    /// Force light.
    Light,
    /// Force dark.
    Dark,
}

/// Reduced-motion preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "queue.ts")]
pub enum ReducedMotionPreference {
    /// Follow the operating system setting.
    #[default]
    System,
    /// Always reduce motion.
    On,
    /// Never reduce motion.
    Off,
}

/// Persisted application settings (a JSON file in the app-data directory).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "queue.ts")]
pub struct AppSettings {
    /// Theme.
    pub theme: ThemePreference,
    /// Panel split sizes in the order queue · viewer · settings.
    pub panel_sizes: Vec<f64>,
    /// Advanced settings mode.
    pub advanced_mode: bool,
    /// Reduced motion.
    pub reduced_motion: ReducedMotionPreference,
    /// Last used output settings.
    pub last_output: OutputSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: ThemePreference::System,
            panel_sizes: vec![300.0, 780.0, 360.0],
            advanced_mode: false,
            reduced_motion: ReducedMotionPreference::System,
            last_output: OutputSettings::default(),
        }
    }
}

/// Batch report serialisation format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS, Default)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "queue.ts")]
pub enum ReportFormat {
    /// Machine-readable JSON.
    #[default]
    Json,
    /// RFC 4180 CSV with formula-injection-safe cells.
    Csv,
}
