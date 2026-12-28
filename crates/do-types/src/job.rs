//! Jobs, items, stages, progress events and results.

use crate::error::DoError;
use crate::format::{EngineId, Format};
use crate::settings::{ChangeSummary, LossContract};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Processing stage for progress reporting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "job.ts")]
pub enum Stage {
    /// Waiting for a worker.
    Queued,
    /// Reading headers / metadata.
    Inspecting,
    /// Decoding source samples.
    Decoding,
    /// Geometry / colour / preprocessing.
    Processing,
    /// Encoding.
    Encoding,
    /// Verifying (re-decode, digests, lossless compare).
    Verifying,
    /// Writing to destination (temp → atomic replace).
    Writing,
    /// Done.
    Complete,
    /// Cancelled by user.
    Canceled,
    /// Failed.
    Failed,
    /// Skipped (collision policy, only-keep-smaller, preflight).
    Skipped,
}

impl Stage {
    /// True for terminal stages.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Stage::Complete | Stage::Canceled | Stage::Failed | Stage::Skipped
        )
    }
}

/// Progress fraction or indeterminate.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export, export_to = "job.ts")]
pub enum Progress {
    /// Fraction 0–1 within the current stage.
    Fraction {
        /// Value.
        value: f32,
    },
    /// Codec offers no meaningful percentage.
    Indeterminate,
}

/// Event emitted by the batch engine. Ordered by `seq` per job.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "job.ts")]
pub struct ProgressEvent {
    /// Job id.
    pub job_id: String,
    /// Item id (None for job-level events).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    /// Monotonic sequence number per job.
    pub seq: u64,
    /// Stage.
    pub stage: Stage,
    /// Progress.
    pub progress: Progress,
    /// Optional message ("encoding frame 12/40").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Error for Failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<DoError>,
    /// Unix milliseconds.
    pub timestamp_ms: u64,
}

/// Verification outcome recorded per item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export, export_to = "job.ts")]
pub enum Verification {
    /// Output reopened by an independent decoder and dimensions/channels matched.
    Reopened {
        /// Decoder used.
        decoder: EngineId,
    },
    /// Byte identity of original preserved (digest).
    ByteIdentity {
        /// BLAKE3 hex.
        digest: String,
    },
    /// JPEG reconstruction from JXL matched the source digest.
    JpegReconstruction {
        /// Source JPEG digest.
        source_digest: String,
        /// Reconstructed digest.
        reconstructed_digest: String,
        /// Match.
        matched: bool,
    },
    /// Sample-exact comparison at original precision (including alpha and hidden RGB).
    SampleExact {
        /// Decoder used for the output.
        decoder: EngineId,
        /// Samples compared.
        samples_compared: u64,
        /// Mismatches (0 for pass).
        mismatches: u64,
        /// Maximum absolute difference observed.
        max_abs_diff: f64,
    },
    /// Not verified (with reason: e.g. lossy contract).
    NotVerified {
        /// Reason.
        reason: String,
    },
}

/// Per-item result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "job.ts")]
pub struct ItemResult {
    /// Item id.
    pub item_id: String,
    /// Final stage.
    pub stage: Stage,
    /// Source path (display).
    pub source_path: String,
    /// Output path (display) if written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_path: Option<String>,
    /// Source bytes.
    pub source_bytes: u64,
    /// Output bytes (complete artifact) if produced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_bytes: Option<u64>,
    /// Savings ratio (may be negative): 1 - output/source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub savings: Option<f64>,
    /// Destination format.
    pub output_format: Format,
    /// Engine versions used ("mozjpeg 4.1.5", "libvips 8.18.6").
    pub engines: Vec<(EngineId, String)>,
    /// Effective contract.
    pub contract: LossContract,
    /// Verification.
    pub verification: Verification,
    /// Change summary as applied.
    pub changes: ChangeSummary,
    /// Error if failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<DoError>,
    /// Wall time in milliseconds.
    pub elapsed_ms: u64,
    /// Whether the output was skipped because it was not smaller.
    pub skipped_not_smaller: bool,
    /// What actually happened to each metadata block, as reported by the export.
    ///
    /// This is the *backend's* report of what was dropped, rewritten or carried over —
    /// not what the policy intended and not what the destination format could in
    /// principle carry. Empty for an item that produced no output (skipped, failed,
    /// cancelled), because nothing was written to have changes about.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub metadata_changes: Vec<crate::metadata::MetadataChange>,
}

/// Job-level status snapshot (for reconnect/reconciliation).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "job.ts")]
pub struct JobStatus {
    /// Job id.
    pub job_id: String,
    /// Total items.
    pub total: u32,
    /// Completed.
    pub complete: u32,
    /// Failed.
    pub failed: u32,
    /// Skipped.
    pub skipped: u32,
    /// Canceled.
    pub canceled: u32,
    /// Currently active item ids.
    pub active: Vec<String>,
    /// Latest sequence number emitted.
    pub last_seq: u64,
    /// Whether the job is paused (between files; codecs cannot pause mid-encode).
    pub paused: bool,
    /// Whether the job has finished.
    pub finished: bool,
    /// Per-item results so far.
    pub results: Vec<ItemResult>,
}
