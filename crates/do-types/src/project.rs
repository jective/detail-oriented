//! Projects: queue references, settings, masks, output choices, comparison state.

use crate::output::OutputSettings;
use crate::settings::{ExportSettings, ProtectionMasks};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Current project schema version.
pub const PROJECT_SCHEMA_VERSION: u32 = 1;

/// A queue item reference (no pixels embedded).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "project.ts")]
pub struct ProjectItem {
    /// Item id.
    pub id: String,
    /// Absolute path as recorded.
    pub path: String,
    /// File size when recorded.
    pub size: u64,
    /// Modification time (unix ms) when recorded.
    pub mtime_ms: u64,
    /// BLAKE3 digest when recorded.
    pub digest: String,
    /// Per-item settings override (None = batch default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<ExportSettings>,
    /// Masks.
    pub masks: ProtectionMasks,
    /// Selected frame/page for preview.
    pub preview_frame: u32,
}

/// Viewer/comparison state worth persisting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, Default)]
#[ts(export, export_to = "project.ts")]
pub struct ComparisonState {
    /// Comparison mode id ("split", "side_by_side", "toggle", "loupe", "difference").
    pub mode: String,
    /// Zoom percentage.
    pub zoom: f32,
    /// Pan x.
    pub pan_x: f32,
    /// Pan y.
    pub pan_y: f32,
    /// Split position 0–1.
    pub split: f32,
    /// Alpha background ("checker", "black", "white", "#rrggbb").
    pub alpha_background: String,
    /// Basis for comparison.
    pub basis: String,
}

/// Project file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "project.ts")]
pub struct Project {
    /// Schema version.
    pub schema_version: u32,
    /// Display name.
    pub name: String,
    /// Items.
    pub items: Vec<ProjectItem>,
    /// Batch default settings.
    pub default_settings: ExportSettings,
    /// Output settings.
    pub output: OutputSettings,
    /// Comparison state.
    pub comparison: ComparisonState,
    /// ISO-8601 saved time.
    pub saved_at: String,
    /// App version that saved it.
    pub app_version: String,
}

/// Status of a project item on reload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "project.ts")]
pub enum ItemReloadStatus {
    /// Same size, mtime and digest.
    Unchanged,
    /// File exists but content changed (previews and journal entries invalid).
    Changed,
    /// File missing.
    Missing,
}

/// Reload report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "project.ts")]
pub struct ProjectReloadReport {
    /// Per-item status.
    pub items: Vec<(String, ItemReloadStatus)>,
    /// Warnings.
    pub warnings: Vec<String>,
}
