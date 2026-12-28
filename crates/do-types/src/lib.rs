//! Shared domain types for DetailOriented Pro.
//!
//! Every type here derives `serde` and `ts_rs::TS`; running `cargo test -p do-types`
//! regenerates the TypeScript bindings under `src/bindings/` (see `TS_EXPORT_DIR`).
//! Rust is the single source of truth for the IPC schema. Nothing in this crate
//! performs I/O or talks to codecs.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod capability;
pub mod color;
pub mod error;
pub mod format;
pub mod geometry;
pub mod inspect;
pub mod job;
pub mod metadata;
pub mod metrics;
pub mod output;
pub mod params;
pub mod preset;
pub mod preview;
pub mod project;
pub mod queue;
pub mod settings;

pub use error::{DoError, ErrorCode};
pub use format::{EngineId, Format};

/// Directory (relative to this crate) that `ts-rs` exports bindings into.
pub const TS_EXPORT_DIR: &str = "src/bindings/"; // via TS_RS_EXPORT_DIR in .cargo/config.toml
