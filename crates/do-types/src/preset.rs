//! Presets: versioned JSON with validation and migration reporting.

use crate::settings::ExportSettings;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Current preset file schema version.
pub const PRESET_SCHEMA_VERSION: u32 = 1;

/// A preset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "preset.ts")]
pub struct Preset {
    /// Preset file schema version.
    pub schema_version: u32,
    /// Stable id (uuid).
    pub id: String,
    /// Display name.
    pub name: String,
    /// Description shown in UI.
    pub description: String,
    /// Built-in presets cannot be deleted (but can be duplicated).
    pub builtin: bool,
    /// Settings.
    pub settings: ExportSettings,
    /// ISO-8601 modified time.
    pub modified_at: String,
}

/// Result of loading/validating a preset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "preset.ts")]
pub struct PresetValidation {
    /// Preset id.
    pub id: String,
    /// Errors that make the preset unusable in this build (missing engine, gated encoder…).
    pub errors: Vec<String>,
    /// Warnings (migrated fields, ignored unknown settings).
    pub warnings: Vec<String>,
    /// Unknown settings encountered (path → value as JSON string).
    pub unknown_settings: Vec<(String, String)>,
    /// Whether a migration was applied.
    pub migrated_from: Option<u32>,
}
