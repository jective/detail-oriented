//! Interactive work: previews, metrics and target searches.
//!
//! # Request ids and stale results
//!
//! The frontend allocates the `request_id` (it is a field of [`PreviewRequest`] and
//! [`MetricsRequest`]), which is what makes stale-result suppression possible on both
//! sides: a slider that moves five times issues five previews, and the page keeps only the
//! result whose id matches the one it is currently waiting for. The backend keeps its own
//! map from the frontend's id to the pool's internal id so `preview_cancel(request_id)`
//! cancels the right in-flight worker request.
//!
//! Superseding is automatic: submitting a preview for an id that is already in flight
//! cancels the earlier one first, so a drag across a quality slider does not queue up
//! twenty full encodes behind the one the user is waiting for.
//!
//! # Why these commands return `()`
//!
//! They return as soon as the request is *queued*. Results arrive on the `preview://`,
//! `metrics://` and `target://` channels. An interactive encode of a 100-megapixel image
//! takes seconds; holding an IPC promise open for it would make every one of these a
//! timeout risk and would serialise them behind each other.

use crate::events;
use crate::state::{AppState, PreviewMemo};
use crate::target;
use do_protocol::{Request, Response};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::metrics::{MetricsRequest, MetricsResult, TargetSearchRequest};
use do_types::preview::{PreviewRequest, PreviewResult};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{Manager, State};

/// Remember the pool id serving a frontend request id, cancelling any predecessor.
fn take_over(state: &AppState, ui_id: u64, pool_id: u64) {
    let previous = state.interactive.lock().insert(ui_id, pool_id);
    if let Some(old) = previous {
        if old != pool_id {
            state.scheduler.cancel_request(old);
        }
    }
}

/// Forget a frontend request id once its work has finished.
///
/// Returns `false` when this completion belongs to a request that has already been
/// **superseded** — the page issued a newer one for the same id while this was running.
/// Its result is then dropped rather than emitted: brief §10 and the frontend's own
/// contract both say a stale result must never reach the viewer, and cancelling the older
/// worker request is not sufficient on its own because a request can finish in the window
/// between the cancel being sent and the worker noticing it.
fn done(state: &AppState, ui_id: u64, pool_id: u64) -> bool {
    let mut map = state.interactive.lock();
    if map.get(&ui_id) == Some(&pool_id) {
        map.remove(&ui_id);
        true
    } else {
        false
    }
}

/// Cancel whatever is serving a frontend request id.
fn cancel(state: &AppState, ui_id: u64) {
    let pool_id = state.interactive.lock().remove(&ui_id);
    if let Some(id) = pool_id {
        state.scheduler.cancel_request(id);
    }
}

/// Rewrite the scratch-relative handles a worker put in a result into artifact handles the
/// page can fetch.
///
/// The worker fills every `PixelBufferDesc::handle` with the *relative path* of the file it
/// wrote; the app is what turns those into opaque, revocable handles. Doing that here — in
/// one place, for every buffer in the result — is what keeps a scratch path from ever
/// reaching the webview.
///
/// # What the page receives
///
/// A **bare handle**, not a URL. `src/ipc/artifacts.ts` builds the URL itself (the scheme
/// differs by platform: `http://do-artifact.localhost/…` on Windows, `do-artifact://…`
/// elsewhere), so handing it a full URL would produce a doubly-prefixed one.
///
/// # Display buffers become PNGs
///
/// The worker writes display buffers as raw RGBA blocks, but the frontend resolver declares
/// `displayEncoding: "png"` and decodes them with `createImageBitmap`. The repack happens
/// here, in the app, because it is the one place that already owns the scratch directory and
/// the artifact lifetime — and because a PNG lets the webview decode off the main thread and
/// cache the result. Source-referred sample buffers are *not* repacked: their whole purpose
/// is to be read at their own precision, so they stay raw with their geometry echoed in the
/// response headers.
struct Publisher<'a, 'h> {
    host: &'a PreviewHost<'h>,
    artifacts: &'a [(String, do_protocol::ArtifactRef)],
    /// Worker key → published handle.
    published: std::collections::HashMap<String, String>,
}

impl<'a, 'h> Publisher<'a, 'h> {
    fn new(host: &'a PreviewHost<'h>, artifacts: &'a [(String, do_protocol::ArtifactRef)]) -> Self {
        Self {
            host,
            artifacts,
            published: std::collections::HashMap::new(),
        }
    }

    fn rel_path_for(&self, key: &str) -> DoResult<&str> {
        self.artifacts
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, a)| a.rel_path.as_str())
            .ok_or_else(|| {
                DoError::new(
                    ErrorCode::ProtocolError,
                    "The image worker described a buffer it did not send",
                )
                .with_detail(format!("no artifact accompanies handle {key:?}"))
            })
    }

    /// Publish a display-referred buffer: repack to PNG and hand back the PNG's handle.
    ///
    /// `retain_raw` keeps the raw block on disk. It is `true` for a preview's three
    /// comparison buffers, because [`PreviewHost::fill_metrics_buffers`] hands those raw
    /// blocks to `do_metrics` — the PNG copy the page fetches is no use to a metric, which
    /// reads samples at the descriptor's own stride and precision. The retained blocks are
    /// owned by the [`PreviewMemo`] and deleted the moment a newer preview supersedes it,
    /// so the scratch cost is bounded by "one live preview per previewed item" rather than
    /// growing with every slider move. Difference maps pass `false`: nothing reads a map
    /// except the page.
    fn display(
        &mut self,
        desc: &mut do_types::preview::PixelBufferDesc,
        retain_raw: bool,
    ) -> DoResult<()> {
        if let Some(h) = self.published.get(&desc.handle) {
            desc.handle = h.clone();
            return Ok(());
        }
        let key = desc.handle.clone();
        let rel = self.rel_path_for(&key)?.to_string();
        let raw_path = self.host.scratch.join(&rel);
        let png_rel = format!("display-{}.png", crate::state::new_handle());
        let png_path = self.host.scratch.join(&png_rel);

        let raw = std::fs::read(&raw_path)?;
        super::queue::write_rgba8_png(
            &png_path,
            &raw,
            desc.width,
            desc.height,
            desc.stride as usize,
        )?;
        if !retain_raw {
            // The raw block was an intermediate; only the PNG is ever fetched.
            let _ = std::fs::remove_file(&raw_path);
        }

        let handle = self.host.artifacts.write().register(
            &png_rel,
            crate::artifact::content_type_for(crate::artifact::ArtifactKind::Png),
        )?;
        self.published.insert(key, handle.clone());
        desc.handle = handle;
        Ok(())
    }

    /// Publish a source-referred sample buffer: raw bytes plus its geometry in the headers.
    fn samples(&mut self, desc: &mut do_types::preview::PixelBufferDesc) -> DoResult<()> {
        if let Some(h) = self.published.get(&desc.handle) {
            desc.handle = h.clone();
            return Ok(());
        }
        let key = desc.handle.clone();
        let rel = self.rel_path_for(&key)?.to_string();
        let handle = self.host.artifacts.write().register_buffer(
            &rel,
            crate::artifact::content_type_for(crate::artifact::ArtifactKind::RawSamples),
            Some(crate::state::BufferGeometry::of(desc)),
        )?;
        self.published.insert(key, handle.clone());
        desc.handle = handle;
        Ok(())
    }

    /// Publish an encoded candidate output. Served as `application/octet-stream` so the
    /// page cannot render it as an image — the decoded comparison must come from the
    /// worker, which is the whole point of an exact preview.
    fn encoded(&mut self, key: &str) -> DoResult<String> {
        if let Some(h) = self.published.get(key) {
            return Ok(h.clone());
        }
        let rel = self.rel_path_for(key)?.to_string();
        let handle = self.host.artifacts.write().register(
            &rel,
            crate::artifact::content_type_for(crate::artifact::ArtifactKind::Encoded),
        )?;
        self.published.insert(key.to_string(), handle.clone());
        Ok(handle)
    }
}

/// The part of the interactive host that owns the preview artifact lifecycle.
///
/// It borrows exactly three things out of [`AppState`] — the scratch directory, the
/// artifact registry and the per-item preview memo — and nothing else, which is what lets
/// an integration test drive the *real* publish-and-then-measure path. `AppState` cannot be
/// constructed without a Tauri window, so a host that took `&AppState` could only ever be
/// tested by re-implementing it, and the defect this type exists to fix
/// (`docs/dev/handoffs.md` § "D2 → backend" 1) was precisely a mismatch between the publish
/// step and the measure step.
pub struct PreviewHost<'a> {
    /// This session's scratch directory: the root every worker handle is relative to.
    pub scratch: &'a std::path::Path,
    /// Artifacts served over `do-artifact://`.
    pub artifacts: &'a parking_lot::RwLock<crate::state::ArtifactRegistry>,
    /// The most recent successful preview per item id.
    pub previews: &'a parking_lot::Mutex<std::collections::HashMap<String, PreviewMemo>>,
}

impl PreviewHost<'_> {
    /// Rewrite a preview result's handles for the page, and remember what it was.
    ///
    /// The memo is taken from the result **before** the handles are rewritten, because
    /// `histograms` needs the scratch-relative encoded artifact and `metrics_request` needs
    /// the scratch-relative raw display blocks; neither is anything the page has or should
    /// have. Superseding a memo deletes the raw blocks the previous one owned.
    pub fn finish_preview(
        &self,
        mut result: PreviewResult,
        artifacts: &[(String, do_protocol::ArtifactRef)],
        settings: do_types::settings::ExportSettings,
        frame_index: u32,
    ) -> DoResult<PreviewResult> {
        let memo = PreviewMemo {
            cache_key: result.cache_key.clone(),
            settings,
            frame_index,
            encoded_rel: result.encoded_artifact.clone(),
            display: crate::state::PreviewDisplayBuffers {
                output: result.output_display.clone(),
                reference: result.reference_display.clone(),
                original: result.original_display.clone(),
                sdr_rendering_of_hdr: result.sdr_rendering_of_hdr,
            },
        };

        let mut pub_ = Publisher::new(self, artifacts);
        pub_.display(&mut result.output_display, true)?;
        pub_.display(&mut result.reference_display, true)?;
        pub_.display(&mut result.original_display, true)?;
        if let Some(s) = result.output_samples.as_mut() {
            pub_.samples(s)?;
        }
        if let Some(s) = result.reference_samples.as_mut() {
            pub_.samples(s)?;
        }
        if let Some(key) = result.encoded_artifact.clone() {
            result.encoded_artifact = Some(pub_.encoded(&key)?);
        }

        // Only now: the publish succeeded, so the new memo really does describe files that
        // exist. Replacing it releases the previous preview's retained raw blocks.
        let superseded = self
            .previews
            .lock()
            .insert(result.item_id.clone(), memo.clone());
        if let Some(old) = superseded {
            self.release_raw_blocks(&old, &memo);
        }
        Ok(result)
    }

    /// Delete the raw display blocks `old` owned, except any that `keep` still points at.
    ///
    /// The pipeline can hand back one handle for two stages (a pass-through export's
    /// output *is* its reference), and two consecutive previews of the same settings could
    /// in principle name the same file, so the survivor's own list is subtracted first.
    fn release_raw_blocks(&self, old: &PreviewMemo, keep: &PreviewMemo) {
        let still_live = keep.display.raw_rel_paths();
        for rel in old.display.raw_rel_paths() {
            if still_live.contains(&rel) || do_protocol::validate_rel_path(&rel).is_err() {
                continue;
            }
            let path = self.scratch.join(&rel);
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => tracing::debug!(
                    path = %path.display(),
                    error = %e,
                    "a superseded preview's raw display block could not be removed"
                ),
            }
        }
    }

    /// Publish a metrics result's difference maps for the page.
    pub fn finish_metrics(
        &self,
        mut result: MetricsResult,
        artifacts: &[(String, do_protocol::ArtifactRef)],
    ) -> DoResult<MetricsResult> {
        let mut pub_ = Publisher::new(self, artifacts);
        for m in result.maps.iter_mut() {
            // Difference maps are display-referred by construction (they are a
            // visualisation, not a measurement), so they take the same PNG route as the
            // preview buffers — but nothing reads them again, so the raw block goes.
            pub_.display(&mut m.display, false)?;
        }
        Ok(result)
    }

    /// The memo for an item, refusing a `cache_key` that is not the current preview's.
    pub fn memo_for(&self, item_id: &str, cache_key: &str) -> DoResult<PreviewMemo> {
        let memo = self.previews.lock().get(item_id).cloned().ok_or_else(|| {
            DoError::new(
                ErrorCode::PreflightRejected,
                "There is no preview of this image to work from",
            )
            .with_detail(format!("no preview recorded for item {item_id}"))
            .with_suggestion("Open the preview first.")
        })?;
        if memo.cache_key != cache_key {
            return Err(DoError::new(
                ErrorCode::IncompatibleParameters,
                "The settings changed since that preview was made",
            )
            .with_detail(format!(
                "asked for cache key {cache_key}, the current preview is {}",
                memo.cache_key
            ))
            .with_suggestion("Let the preview finish updating and ask again."));
        }
        Ok(memo)
    }

    /// Fill in a metrics request's `buffers` from the item's current preview.
    ///
    /// # Why the page's own `buffers` are discarded
    ///
    /// `do_metrics::image::load` resolves each `PixelBufferDesc::handle` against the
    /// scratch directory and reads raw samples per its `stride`, `channels` and `format`.
    /// The handles the page holds are artifact-registry tokens for `display-<uuid>.png`
    /// copies — neither a scratch-relative path nor a raw block — so a request built from
    /// them failed with `io — could not read the pixel buffer …` every single time
    /// (`docs/dev/handoffs.md` § "D2 → backend" 1). The page has no way to name the scratch
    /// file, deliberately: it never sees paths.
    ///
    /// Filling them here is also the safer shape, and the same one `histograms` already
    /// uses: the descriptors are the worker's own, they are pinned to the `cache_key` the
    /// request names, and the page can no longer ask for a measurement of buffers that do
    /// not belong to the preview it is showing.
    ///
    /// `region_rect` is the one field that **is** taken from the request, and only for
    /// [`AnalysisExtent::Region`]. `do-metrics` does not read protection masks and neither
    /// does `preview`, so the page is the only party that can resolve a region id to
    /// pixels — and a rectangle is not a path, so nothing escapes by accepting it.
    ///
    /// [`AnalysisExtent::Region`]: do_types::metrics::AnalysisExtent::Region
    pub fn fill_metrics_buffers(&self, req: &mut MetricsRequest) -> DoResult<()> {
        let memo = self.memo_for(&req.item_id, &req.cache_key)?;
        let region_rect = match &req.extent {
            do_types::metrics::AnalysisExtent::Region { .. } => {
                req.buffers.as_ref().and_then(|b| b.region_rect)
            }
            _ => None,
        };
        req.buffers = Some(memo.display.metrics_buffers(&memo.settings, region_rect));
        Ok(())
    }
}

// Ask for a preview. Returns immediately; the result arrives on `preview://result`.
#[tauri::command]
pub async fn preview_request(state: State<'_, AppState>, req: PreviewRequest) -> DoResult<()> {
    let ui_id = req.request_id;
    let item_id = req.item_id.clone();
    let path = state.source_path(&req.item_id)?;

    // The worker needs the path; the frontend never sends one, and anything it did send is
    // replaced here so a `source_path` in the payload cannot become an authorisation.
    let mut req = req;
    req.source_path = Some(path.display().to_string());
    let settings = req.settings.clone();
    let frame_index = req.frame_index;

    let app = state.app.clone();
    let pool = state.scheduler.pool().clone();
    let pool_id = pool.next_request_id();
    take_over(&state, ui_id, pool_id);

    pool.submit_id(
        pool_id,
        do_scheduler::Priority::High,
        Request::Preview(req),
        None,
        Box::new(move |outcome| {
            let Some(state) = app.try_state::<AppState>() else {
                return;
            };
            if !done(&state, ui_id, pool_id) {
                tracing::debug!(
                    ui_id,
                    pool_id,
                    "dropping a superseded preview result rather than emitting it"
                );
                return;
            }
            match outcome {
                Ok(Response::Previewed { result, artifacts }) => {
                    match state.preview_host().finish_preview(
                        result,
                        &artifacts,
                        settings.clone(),
                        frame_index,
                    ) {
                        Ok(result) => events::emit(&app, events::PREVIEW, result),
                        Err(e) => events::request_error(
                            &app,
                            events::PREVIEW_ERROR,
                            ui_id,
                            Some(item_id.clone()),
                            e,
                        ),
                    }
                }
                Ok(Response::Error(e)) | Err(e) => events::request_error(
                    &app,
                    events::PREVIEW_ERROR,
                    ui_id,
                    Some(item_id.clone()),
                    e,
                ),
                Ok(other) => events::request_error(
                    &app,
                    events::PREVIEW_ERROR,
                    ui_id,
                    Some(item_id.clone()),
                    super::queue::unexpected("a preview", &other),
                ),
            }
        }),
    );
    Ok(())
}

/// Cancel a preview by the id the frontend gave it.
#[tauri::command]
pub fn preview_cancel(state: State<'_, AppState>, request_id: u64) -> DoResult<()> {
    cancel(&state, request_id);
    Ok(())
}

/// Ask for metrics on an already-encoded preview. Result on `metrics://result`.
///
/// The three display buffers to compare are filled in **here**, from the preview memo the
/// `cache_key` names — see [`PreviewHost::fill_metrics_buffers`] for why anything the page
/// sends in `buffers` cannot work. A stale key is refused with `incompatible_parameters`
/// rather than measured against the wrong settings, exactly as `histograms` does.
#[tauri::command]
pub async fn metrics_request(state: State<'_, AppState>, req: MetricsRequest) -> DoResult<()> {
    let ui_id = req.request_id;
    let item_id = req.item_id.clone();
    // Confirms the item is still queued and authorised before any work is scheduled.
    let _ = state.source_path(&req.item_id)?;

    let mut req = req;
    state.preview_host().fill_metrics_buffers(&mut req)?;

    let app = state.app.clone();
    let pool = state.scheduler.pool().clone();
    let pool_id = pool.next_request_id();
    take_over(&state, ui_id, pool_id);

    pool.submit_id(
        pool_id,
        do_scheduler::Priority::High,
        Request::Metrics(req),
        None,
        Box::new(move |outcome| {
            let Some(state) = app.try_state::<AppState>() else {
                return;
            };
            if !done(&state, ui_id, pool_id) {
                tracing::debug!(
                    ui_id,
                    pool_id,
                    "dropping a superseded metrics result rather than emitting it"
                );
                return;
            }
            match outcome {
                Ok(Response::Measured { result, artifacts }) => {
                    match state.preview_host().finish_metrics(result, &artifacts) {
                        Ok(r) => events::emit(&app, events::METRICS, r),
                        Err(e) => events::request_error(
                            &app,
                            events::METRICS_ERROR,
                            ui_id,
                            Some(item_id.clone()),
                            e,
                        ),
                    }
                }
                Ok(Response::Error(e)) | Err(e) => events::request_error(
                    &app,
                    events::METRICS_ERROR,
                    ui_id,
                    Some(item_id.clone()),
                    e,
                ),
                Ok(other) => events::request_error(
                    &app,
                    events::METRICS_ERROR,
                    ui_id,
                    Some(item_id.clone()),
                    super::queue::unexpected("a metrics run", &other),
                ),
            }
        }),
    );
    Ok(())
}

/// Source-referred histograms for the item's most recent preview.
///
/// `cache_key` is the key the page received with that preview. It is checked rather than
/// ignored: settings may have changed since, and answering with distributions computed
/// from different settings would be a fabricated result presented as a measurement.
///
/// This is deliberately **not** the same thing as the display-referred histograms the page
/// can compute for itself from the three display buffers. These come from the samples as
/// stored, at their own precision and in their own colour space, which is the only honest
/// reading for a 16-bit, CMYK, wide-gamut or HDR source.
#[tauri::command]
pub async fn histograms(
    state: State<'_, AppState>,
    item_id: String,
    cache_key: String,
) -> DoResult<do_types::metrics::HistogramSet> {
    let path = state.source_path(&item_id)?;
    let memo = state.preview_host().memo_for(&item_id, &cache_key)?;

    let scheduler = state.scheduler.clone();
    let request = Request::Histograms {
        path: path.display().to_string(),
        settings: memo.settings,
        // Previews are produced with no protection masks (see `do_pipeline::preview`), so
        // passing masks here would describe a *different* processed image than the one the
        // preview showed.
        masks: Default::default(),
        frame: Some(memo.frame_index),
        encoded_artifact: memo.encoded_rel,
    };
    let response = tauri::async_runtime::spawn_blocking(move || scheduler.request_now(request))
        .await
        .map_err(|e| DoError::internal(format!("the histogram task failed: {e}")))??;
    match response {
        Response::Histograms { set } => Ok(set),
        Response::Error(e) => Err(e),
        other => Err(super::queue::unexpected("histograms", &other)),
    }
}

/// Cancel a metrics run.
#[tauri::command]
pub fn metrics_cancel(state: State<'_, AppState>, request_id: u64) -> DoResult<()> {
    cancel(&state, request_id);
    Ok(())
}

/// Start a target search. Result on `target://result`, failures on `target://error`.
///
/// The search runs on its own thread and issues ordinary preview and metrics requests
/// through the pool, so it shares workers fairly with whatever the user is doing.
#[tauri::command]
pub async fn target_search_start(
    state: State<'_, AppState>,
    req: TargetSearchRequest,
) -> DoResult<()> {
    let ui_id = req.request_id;
    let item_id = req.item_id.clone();
    let path = state.source_path(&req.item_id)?;
    // Fail fast on a format that has no axis, rather than starting a thread that
    // immediately reports the same thing.
    target::axis_for(&req.base_settings)?;

    let cancel_flag = Arc::new(AtomicBool::new(false));
    state.searches.lock().insert(ui_id, cancel_flag.clone());
    let app = state.app.clone();

    std::thread::Builder::new()
        .name("do-target-search".into())
        .spawn(move || {
            let Some(state) = app.try_state::<AppState>() else {
                return;
            };
            let mut measure = target::PoolMeasure::new(
                state.scheduler.clone(),
                &req,
                path.display().to_string(),
                cancel_flag.clone(),
            );
            let outcome = target::search(&req, &mut measure);
            state.searches.lock().remove(&ui_id);
            match outcome {
                Ok(result) => events::emit(&app, events::TARGET_SEARCH, result),
                Err(e) => events::request_error(
                    &app,
                    events::TARGET_SEARCH_ERROR,
                    ui_id,
                    Some(item_id),
                    e,
                ),
            }
        })
        .map_err(|e| DoError::internal(format!("a target search could not be started: {e}")))?;
    Ok(())
}

/// Cancel a running target search.
#[tauri::command]
pub fn target_search_cancel(state: State<'_, AppState>, request_id: u64) -> DoResult<()> {
    if let Some(flag) = state.searches.lock().remove(&request_id) {
        flag.store(true, Ordering::SeqCst);
    }
    cancel(&state, request_id);
    Ok(())
}

/// Reject a request whose id is already serving something else in a different role.
/// Exposed for the error text, which the UI shows verbatim.
pub fn duplicate_request(id: u64) -> DoError {
    DoError::new(
        ErrorCode::IncompatibleParameters,
        "That request id is already in use",
    )
    .with_detail(format!("request id {id}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ArtifactRegistry;
    use do_types::color::{HdrPolicy, ToneMapOperator};
    use do_types::geometry::CropRect;
    use do_types::metrics::{
        AnalysisExtent, ComparisonBasis, CompositeBackground, MetricId, MetricsBuffers,
        SdrPathStatus,
    };
    use do_types::preview::{
        ByteCount, PixelBufferDesc, PreviewFidelity, PreviewResult, SampleFormat,
    };
    use do_types::settings::ExportSettings;

    /// A scratch directory with a real RGBA block per name, plus the artifact table the
    /// worker would have sent alongside them.
    struct Scratch {
        _dir: tempfile::TempDir,
        path: std::path::PathBuf,
        artifacts: Vec<(String, do_protocol::ArtifactRef)>,
    }

    const W: u32 = 4;
    const H: u32 = 3;

    fn scratch(names: &[&str]) -> Scratch {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = dir.path().to_path_buf();
        let mut artifacts = Vec::new();
        for (i, name) in names.iter().enumerate() {
            // Distinct bytes per buffer, so a mixed-up handle would be visible.
            let block: Vec<u8> = (0..(W * H * 4) as usize)
                .map(|k| (k + i * 7) as u8)
                .collect();
            std::fs::write(path.join(name), &block).expect("write the raw block");
            artifacts.push((
                (*name).to_string(),
                do_protocol::ArtifactRef {
                    rel_path: (*name).to_string(),
                    bytes: block.len() as u64,
                    digest: String::new(),
                },
            ));
        }
        Scratch {
            _dir: dir,
            path,
            artifacts,
        }
    }

    fn desc(handle: &str) -> PixelBufferDesc {
        PixelBufferDesc {
            handle: handle.to_string(),
            width: W,
            height: H,
            channels: 4,
            format: SampleFormat::U8,
            stride: W * 4,
            premultiplied: false,
            interpretation: "srgb8-display".to_string(),
        }
    }

    fn preview_result(item: &str, cache_key: &str, names: [&str; 3], hdr: bool) -> PreviewResult {
        PreviewResult {
            request_id: 1,
            item_id: item.to_string(),
            fidelity: PreviewFidelity::Exact,
            cache_key: cache_key.to_string(),
            encoded_artifact: None,
            byte_count: ByteCount::Exact { bytes: 1 },
            notes: Vec::new(),
            output_display: desc(names[0]),
            reference_display: desc(names[1]),
            original_display: desc(names[2]),
            output_samples: None,
            reference_samples: None,
            changes: Default::default(),
            elapsed_ms: 0,
            sdr_rendering_of_hdr: hdr,
        }
    }

    struct Host {
        registry: parking_lot::RwLock<ArtifactRegistry>,
        previews: parking_lot::Mutex<std::collections::HashMap<String, PreviewMemo>>,
    }

    fn host(scratch: &std::path::Path) -> Host {
        Host {
            registry: parking_lot::RwLock::new(ArtifactRegistry::new(scratch.to_path_buf())),
            previews: parking_lot::Mutex::new(std::collections::HashMap::new()),
        }
    }

    impl Host {
        fn view<'a>(&'a self, scratch: &'a std::path::Path) -> PreviewHost<'a> {
            PreviewHost {
                scratch,
                artifacts: &self.registry,
                previews: &self.previews,
            }
        }
    }

    /// The buffers the page would build from a published `PreviewResult`: registry handles
    /// for PNG copies, which is the whole problem.
    fn page_buffers(published: &PreviewResult) -> MetricsBuffers {
        MetricsBuffers {
            output_display: published.output_display.clone(),
            reference_display: published.reference_display.clone(),
            original_display: published.original_display.clone(),
            sdr_path: SdrPathStatus::Sdr,
            region_rect: None,
        }
    }

    fn metrics_request(item: &str, cache_key: &str, buffers: MetricsBuffers) -> MetricsRequest {
        MetricsRequest {
            request_id: 1,
            item_id: item.to_string(),
            cache_key: cache_key.to_string(),
            basis: ComparisonBasis::CompressionOnly,
            extent: AnalysisExtent::FullImage,
            metrics: vec![MetricId::Psnr],
            background: CompositeBackground::Black,
            difference_maps: Vec::new(),
            buffers: Some(buffers),
            map_amplification: None,
        }
    }

    /// The defect from `docs/dev/handoffs.md` § "D2 → backend" 1, in one test: the handles
    /// the page holds are PNG-copy registry tokens, and the buffers the worker is given
    /// must be the raw scratch-relative blocks instead.
    #[test]
    fn metrics_buffers_are_taken_from_the_memo_and_not_from_the_page() {
        let s = scratch(&["out.bin", "ref.bin", "orig.bin"]);
        let h = host(&s.path);
        let host_view = h.view(&s.path);

        let published = host_view
            .finish_preview(
                preview_result("item", "key-1", ["out.bin", "ref.bin", "orig.bin"], false),
                &s.artifacts,
                ExportSettings::default(),
                0,
            )
            .expect("the preview publishes");

        // What the page received is not a scratch-relative path and not a raw block.
        for h in [
            &published.output_display.handle,
            &published.reference_display.handle,
            &published.original_display.handle,
        ] {
            assert!(!s.path.join(h).exists(), "{h} is also a scratch path");
            assert_eq!(
                h.replace(['-', '.', '/'], ""),
                *h,
                "a page handle must be an opaque token"
            );
        }

        let mut req = metrics_request("item", "key-1", page_buffers(&published));
        host_view
            .fill_metrics_buffers(&mut req)
            .expect("the memo matches this cache key");
        let filled = req.buffers.expect("buffers filled");
        assert_eq!(filled.output_display.handle, "out.bin");
        assert_eq!(filled.reference_display.handle, "ref.bin");
        assert_eq!(filled.original_display.handle, "orig.bin");
        // And the raw blocks are still on disk, which is what `Publisher::display` used to
        // delete out from under `do_metrics::image::load`.
        for name in ["out.bin", "ref.bin", "orig.bin"] {
            assert!(s.path.join(name).is_file(), "{name} was deleted");
        }
    }

    #[test]
    fn a_stale_or_unknown_cache_key_is_refused_rather_than_measured() {
        let s = scratch(&["out.bin", "ref.bin", "orig.bin"]);
        let h = host(&s.path);
        let host_view = h.view(&s.path);

        // Nothing previewed yet.
        let mut req = metrics_request(
            "item",
            "key-1",
            page_buffers(&preview_result(
                "item",
                "key-1",
                ["out.bin", "ref.bin", "orig.bin"],
                false,
            )),
        );
        let err = host_view.fill_metrics_buffers(&mut req).unwrap_err();
        assert_eq!(err.code, ErrorCode::PreflightRejected, "{err:?}");

        host_view
            .finish_preview(
                preview_result("item", "key-1", ["out.bin", "ref.bin", "orig.bin"], false),
                &s.artifacts,
                ExportSettings::default(),
                0,
            )
            .unwrap();
        let mut stale = metrics_request(
            "item",
            "key-0",
            page_buffers(&preview_result(
                "item",
                "key-0",
                ["out.bin", "ref.bin", "orig.bin"],
                false,
            )),
        );
        let err = host_view.fill_metrics_buffers(&mut stale).unwrap_err();
        assert_eq!(err.code, ErrorCode::IncompatibleParameters, "{err:?}");
        assert!(err.detail.unwrap().contains("key-1"));
    }

    /// `region_rect` is the one thing the page is still trusted for, and only where the
    /// extent asks for it: nothing else can resolve a protection-region id to pixels.
    #[test]
    fn only_the_region_rectangle_survives_from_the_page() {
        let s = scratch(&["out.bin", "ref.bin", "orig.bin"]);
        let h = host(&s.path);
        let host_view = h.view(&s.path);
        host_view
            .finish_preview(
                preview_result("item", "key-1", ["out.bin", "ref.bin", "orig.bin"], false),
                &s.artifacts,
                ExportSettings::default(),
                0,
            )
            .unwrap();

        let rect = CropRect {
            x: 1,
            y: 1,
            width: 2,
            height: 2,
        };
        let mut sent = page_buffers(&preview_result(
            "item",
            "key-1",
            ["out.bin", "ref.bin", "orig.bin"],
            false,
        ));
        sent.region_rect = Some(rect);

        let mut region = metrics_request("item", "key-1", sent.clone());
        region.extent = AnalysisExtent::Region {
            region_id: "r1".into(),
        };
        host_view.fill_metrics_buffers(&mut region).unwrap();
        assert_eq!(region.buffers.unwrap().region_rect, Some(rect));

        // Full image: the rectangle is meaningless and is dropped rather than carried.
        let mut full = metrics_request("item", "key-1", sent);
        host_view.fill_metrics_buffers(&mut full).unwrap();
        assert_eq!(full.buffers.unwrap().region_rect, None);
    }

    /// `sdr_path` comes from the preview's own report plus the settings it was made with.
    /// `do_metrics` refuses `HdrUnmapped`, so a caller that could choose this value could
    /// also get a meaningless number out of an HDR source by claiming `Sdr`.
    #[test]
    fn the_sdr_path_is_derived_from_the_preview_not_asserted_by_the_caller() {
        let s = scratch(&["out.bin", "ref.bin", "orig.bin"]);
        let h = host(&s.path);
        let host_view = h.view(&s.path);

        let mut settings = ExportSettings::default();
        settings.color.hdr = HdrPolicy::ToneMap {
            operator: ToneMapOperator::ReinhardLuminance,
            target_nits: 203.0,
        };
        host_view
            .finish_preview(
                // The preview reported an SDR rendering of an HDR source.
                preview_result("item", "key-1", ["out.bin", "ref.bin", "orig.bin"], true),
                &s.artifacts,
                settings,
                0,
            )
            .unwrap();

        // The page claimed plain `Sdr`, which would have scored HDR-derived buffers as if
        // nothing had happened to them.
        let mut req = metrics_request(
            "item",
            "key-1",
            page_buffers(&preview_result(
                "item",
                "key-1",
                ["out.bin", "ref.bin", "orig.bin"],
                true,
            )),
        );
        host_view.fill_metrics_buffers(&mut req).unwrap();
        match req.buffers.unwrap().sdr_path {
            SdrPathStatus::HdrMappedToSdr { policy } => {
                assert!(policy.contains("ReinhardLuminance"), "{policy}");
                assert!(policy.contains("203"), "{policy}");
            }
            other => panic!("expected the mapped-to-SDR status, got {other:?}"),
        }
    }

    /// The retained raw blocks are owned by the memo: superseding it releases them, so
    /// scratch holds one live preview per previewed item rather than one per slider move.
    #[test]
    fn superseding_a_preview_releases_the_raw_blocks_it_owned() {
        let s = scratch(&["a1.bin", "a2.bin", "a3.bin", "b1.bin", "b2.bin", "b3.bin"]);
        let h = host(&s.path);
        let host_view = h.view(&s.path);

        host_view
            .finish_preview(
                preview_result("item", "key-a", ["a1.bin", "a2.bin", "a3.bin"], false),
                &s.artifacts,
                ExportSettings::default(),
                0,
            )
            .unwrap();
        for n in ["a1.bin", "a2.bin", "a3.bin"] {
            assert!(s.path.join(n).is_file(), "{n} should still be live");
        }

        host_view
            .finish_preview(
                preview_result("item", "key-b", ["b1.bin", "b2.bin", "b3.bin"], false),
                &s.artifacts,
                ExportSettings::default(),
                0,
            )
            .unwrap();
        for n in ["a1.bin", "a2.bin", "a3.bin"] {
            assert!(!s.path.join(n).exists(), "{n} was not released");
        }
        for n in ["b1.bin", "b2.bin", "b3.bin"] {
            assert!(s.path.join(n).is_file(), "{n} was released too early");
        }

        // A different item's preview does not disturb this one.
        host_view
            .finish_preview(
                preview_result("other", "key-c", ["b1.bin", "b2.bin", "b3.bin"], false),
                &s.artifacts,
                ExportSettings::default(),
                0,
            )
            .unwrap();
        for n in ["b1.bin", "b2.bin", "b3.bin"] {
            assert!(s.path.join(n).is_file(), "{n} was released by another item");
        }
    }

    /// A preview whose output and reference are the same file (a pass-through export)
    /// must not have that one block deleted twice, nor released while it is still in use.
    #[test]
    fn a_shared_display_block_is_listed_once_and_released_once() {
        let s = scratch(&["same.bin", "orig.bin", "next.bin"]);
        let h = host(&s.path);
        let host_view = h.view(&s.path);

        let shared = preview_result("item", "key-a", ["same.bin", "same.bin", "orig.bin"], false);
        let published = host_view
            .finish_preview(shared, &s.artifacts, ExportSettings::default(), 0)
            .unwrap();
        // One PNG, published once and reused for both descriptors.
        assert_eq!(
            published.output_display.handle,
            published.reference_display.handle
        );
        assert_eq!(h.previews.lock()["item"].display.raw_rel_paths().len(), 2);

        host_view
            .finish_preview(
                preview_result("item", "key-b", ["next.bin", "next.bin", "next.bin"], false),
                &s.artifacts,
                ExportSettings::default(),
                0,
            )
            .unwrap();
        assert!(!s.path.join("same.bin").exists());
        assert!(!s.path.join("orig.bin").exists());
        assert!(s.path.join("next.bin").is_file());
    }
}
