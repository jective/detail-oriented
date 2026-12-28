//! Presets and projects: versioned JSON persistence with validation, migration and
//! unknown-setting reporting.
//!
//! Three guarantees this crate exists to provide:
//!
//! 1. **Nothing is silently substituted.** If a preset asks for an encoder this build does
//!    not have, [`validate::validate_preset`] returns an error naming the engine. It never
//!    quietly picks a different codec, and it never renames a lossy preset "lossless".
//! 2. **Nothing is silently dropped.** Loading a file records every key it contained that
//!    the current schema does not understand ([`migrate::unknown_fields`]), so a preset
//!    written by a newer build round-trips with a visible warning instead of losing data
//!    without saying so.
//! 3. **Schema changes are explicit.** [`migrate::MIGRATIONS`] is an ordered table of
//!    version-to-version steps; loading a file older than
//!    [`do_types::preset::PRESET_SCHEMA_VERSION`] runs them in order and reports
//!    `migrated_from`.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod builtin;
pub mod migrate;
pub mod projects;
pub mod store;
pub mod validate;

pub use builtin::{builtin_presets, BUILTIN_NAMES};
pub use migrate::{unknown_fields, LoadedPreset};
pub use projects::{revalidate_project, LoadedProject, ProjectStore};
pub use store::PresetStore;
pub use validate::{validate_preset, validate_settings_against_registry};

/// ISO-8601 (RFC 3339) timestamp for the `modified_at` / `saved_at` fields.
pub fn now_iso8601() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}
