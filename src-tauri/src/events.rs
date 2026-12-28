//! Event channels: names, payloads and ordering guarantees.
//!
//! The channel names are the ones in `src/ipc/commands.ts`'s `EVENTS` map and are asserted
//! against it by `tests/command_names.rs`.
//!
//! # Ordering
//!
//! Tauri delivers events to the webview in the order they were emitted from a given
//! thread, but the application emits from several threads (one per pool worker, plus the
//! scan thread). Every progress event therefore carries a **sequence number from one
//! session-wide counter**, so the frontend can order events across channels, notice a gap,
//! and — after a reload or a reconnect — ask `batch_status` for the authoritative snapshot
//! and discard anything with a sequence number at or below the `last_seq` in it.
//!
//! That is why `JobStatus::last_seq` exists and why reconciliation is a *snapshot plus a
//! watermark* rather than a replay: replaying would require an unbounded event log.

use do_types::error::DoError;
use do_types::job::{ItemResult, ProgressEvent};
use do_types::queue::ScanEvent;
use serde::Serialize;
use tauri::{AppHandle, Emitter};

/// Incremental scan results.
pub const SCAN: &str = "scan://event";
/// Batch stage/progress updates.
pub const BATCH_PROGRESS: &str = "batch://progress";
/// One terminal result per batch item.
pub const BATCH_ITEM_RESULT: &str = "batch://item-result";
/// A completed preview.
pub const PREVIEW: &str = "preview://result";
/// A failed preview.
pub const PREVIEW_ERROR: &str = "preview://error";
/// A completed metrics run.
pub const METRICS: &str = "metrics://result";
/// A failed metrics run.
pub const METRICS_ERROR: &str = "metrics://error";
/// A completed target search.
pub const TARGET_SEARCH: &str = "target://result";
/// A failed target search.
pub const TARGET_SEARCH_ERROR: &str = "target://error";
/// The capability registry changed (first probe, or a re-probe).
pub const CAPABILITIES_CHANGED: &str = "capabilities://changed";

/// Every channel this backend emits on, for the contract test.
pub const EVENT_NAMES: &[&str] = &[
    SCAN,
    BATCH_PROGRESS,
    BATCH_ITEM_RESULT,
    PREVIEW,
    PREVIEW_ERROR,
    METRICS,
    METRICS_ERROR,
    TARGET_SEARCH,
    TARGET_SEARCH_ERROR,
    CAPABILITIES_CHANGED,
];

/// Payload shared by every `*://error` channel.
#[derive(Debug, Clone, Serialize)]
pub struct RequestErrorEvent {
    /// The request id the frontend supplied.
    pub request_id: u64,
    /// The item the request was about, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    /// What went wrong.
    pub error: DoError,
}

/// Emit a payload, logging rather than propagating a failure.
///
/// An emit fails only when the window has gone away, which is not a condition any caller
/// can act on — the work it was reporting is already done or already abandoned.
pub fn emit<T: Serialize + Clone>(app: &AppHandle, channel: &str, payload: T) {
    if let Err(e) = app.emit(channel, payload) {
        tracing::debug!(channel, error = %e, "an event could not be delivered; the window is gone");
    }
}

/// Emit a scan event.
pub fn scan(app: &AppHandle, event: ScanEvent) {
    emit(app, SCAN, event);
}

/// Emit a batch progress event.
pub fn batch_progress(app: &AppHandle, event: ProgressEvent) {
    emit(app, BATCH_PROGRESS, event);
}

/// Emit a terminal item result.
pub fn batch_item_result(app: &AppHandle, result: ItemResult) {
    emit(app, BATCH_ITEM_RESULT, result);
}

/// Emit an error on one of the interactive channels.
pub fn request_error(
    app: &AppHandle,
    channel: &str,
    request_id: u64,
    item_id: Option<String>,
    error: DoError,
) {
    emit(
        app,
        channel,
        RequestErrorEvent {
            request_id,
            item_id,
            error,
        },
    );
}

/// The [`do_scheduler::EventSink`] the batch engine writes into: it forwards every progress
/// update and every terminal result straight to the webview.
pub struct TauriEvents {
    app: AppHandle,
}

impl TauriEvents {
    /// Wrap an app handle.
    pub fn new(app: AppHandle) -> Self {
        Self { app }
    }
}

impl do_scheduler::EventSink for TauriEvents {
    fn progress(&self, event: ProgressEvent) {
        batch_progress(&self.app, event);
    }

    fn item_result(&self, result: ItemResult) {
        batch_item_result(&self.app, result);
    }
}
