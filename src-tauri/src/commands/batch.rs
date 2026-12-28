//! Preflight, batch control, journal and reports.
//!
//! # Planning
//!
//! [`plan`] is the single place that turns "these queue items, these settings, this output
//! configuration" into "these source→destination pairs". Both [`preflight`] and
//! [`batch_start`] call it, with the same arguments, which is the only way to guarantee
//! that what preflight showed the user is what the batch is going to do. A second,
//! independent path would drift.
//!
//! # Overwrites
//!
//! `batch_start` takes `confirm_overwrites`. When the collision policy is `Overwrite` and
//! preflight found files that would be replaced, the batch is refused unless that flag is
//! set — the frontend is expected to have shown the explicit list from
//! [`do_types::output::PreflightReport::overwrites`] first. The check lives here, not in
//! the frontend, so a bug in the dialog cannot cost a user their originals.

use crate::state::AppState;
use do_fs::naming::{NameContext, Template};
use do_fs::preflight::{PlannedItem, PreflightOptions};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::job::JobStatus;
use do_types::output::{OutputLocation, OutputSettings, PreflightReport, PreflightSeverity};
use do_types::project::ProjectReloadReport;
use do_types::queue::ReportFormat;
use do_types::settings::{ExportSettings, ProtectionMasks};
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use tauri::State;
use tauri_plugin_dialog::DialogExt;

/// The id of a started job.
#[derive(Debug, Clone, Serialize)]
pub struct JobStarted {
    /// Job id, used with `batch_status`, `batch_cancel`, … .
    pub job_id: String,
}

/// A resumed job plus what revalidation found.
#[derive(Debug, Clone, Serialize)]
pub struct ResumedJob {
    /// The new job id.
    pub job_id: String,
    /// Per-item revalidation outcome.
    pub revalidation: ProjectReloadReport,
}

/// One item, fully resolved to a destination.
pub struct Planned {
    /// Queue item id.
    pub item_id: String,
    /// Authorised source path.
    pub source: PathBuf,
    /// Settings in force for this item.
    pub settings: ExportSettings,
    /// Destination directory.
    pub dest_dir: PathBuf,
    /// Naming context for the primary output (frame index 0).
    pub name: NameContext,
    /// Naming contexts for the *additional* outputs, one per frame after the first, in
    /// frame order. Empty unless the item's policy is
    /// [`MultiImagePolicy::SeparateFiles`] and the source really has more than one frame.
    pub extra_names: Vec<NameContext>,
    /// Size on disk now, used for the disk estimate and the savings figure.
    pub source_bytes: u64,
    /// Modification time now, for revalidation on resume.
    pub source_mtime_ms: u64,
}

/// The quality token the naming template substitutes, taken from the real parameter rather
/// than from a stored label, so `{quality}` in a file name always matches the encode.
fn quality_token(settings: &ExportSettings) -> String {
    use do_types::params::{EncodeParams, JpegQuality};
    match &settings.encode {
        EncodeParams::Jpeg(p) => match p.quality {
            JpegQuality::Quality { value } => format!("q{value}"),
            JpegQuality::Distance { value } => format!("d{value}"),
        },
        EncodeParams::Webp(p) => format!("q{}", p.quality.round() as i64),
        EncodeParams::Avif(p) => format!("q{}", p.quality),
        EncodeParams::Jxl(p) => format!("d{}", p.distance),
        EncodeParams::Heif(p) => format!("q{}", p.quality),
        EncodeParams::Tiff(p) => format!("q{}", p.quality),
        // Formats with no quality parameter substitute their compression character
        // instead of an invented number.
        other => {
            if other.claims_lossless() {
                "lossless".to_string()
            } else {
                "default".to_string()
            }
        }
    }
}

/// How many files this item will produce.
///
/// `SeparateFiles` writes one output per frame or page, so the batch has to plan (and
/// preflight, and authorise) a destination for each. Every other policy produces exactly
/// one file: `PreserveAll` puts every frame inside one container, and `SelectIndex` writes
/// the single frame the user chose.
///
/// Returns 1 when the frame count is not known, because guessing it would either lose
/// outputs (planning one destination for a five-page TIFF, which then fails at commit with
/// "more output files than the naming template planned for") or invent them.
/// [`ensure_frame_counts_known`] is what makes the count known before this is asked.
fn separate_files_outputs(
    info: Option<&do_types::inspect::ImageInfo>,
    settings: &ExportSettings,
) -> u32 {
    use do_types::settings::MultiImagePolicy;
    if settings.multi_image.policy != MultiImagePolicy::SeparateFiles {
        return 1;
    }
    info.map(|i| i.frames.len().max(1) as u32).unwrap_or(1)
}

/// Inspect any item that is about to be planned as separate files and has not been
/// inspected yet, so [`separate_files_outputs`] knows its real frame count.
///
/// Only runs for items whose effective policy is `SeparateFiles`; an ordinary single-output
/// batch is not made to wait for inspections it does not need. An inspection that fails is
/// left alone rather than propagated: the item then plans as one output and preflight or the
/// export reports the real problem with the real file, which is a better error than
/// "could not inspect" from a step the user did not ask for.
async fn ensure_frame_counts_known(
    state: &State<'_, AppState>,
    ids: &[String],
    settings: &ExportSettings,
    overrides: &HashMap<String, ExportSettings>,
) {
    use do_types::settings::MultiImagePolicy;
    let needed: Vec<String> = {
        let queue = state.queue.read();
        ids.iter()
            .filter(|id| {
                let policy = overrides.get(*id).unwrap_or(settings).multi_image.policy;
                policy == MultiImagePolicy::SeparateFiles
                    && queue
                        .get(id)
                        .map(|e| e.public.info.is_none())
                        .unwrap_or(false)
            })
            .cloned()
            .collect()
    };
    for id in needed {
        if let Err(e) = super::queue::inspect_item(state.clone(), id.clone()).await {
            tracing::warn!(
                item = %id, error = %e,
                "could not inspect an item planned as separate files; it will be planned as \
                 a single output and the real error will surface from the export"
            );
        }
    }
}

/// Resolve every item's destination directory and naming context.
///
/// Errors here are *whole-batch* problems (an unknown output root, an unparsable naming
/// template). Per-item problems are the business of preflight, which reports them as issues
/// against the item rather than failing the call.
pub fn plan(
    state: &AppState,
    ids: &[String],
    settings: &ExportSettings,
    overrides: &HashMap<String, ExportSettings>,
    output: &OutputSettings,
) -> DoResult<Vec<Planned>> {
    if ids.is_empty() {
        return Err(DoError::new(
            ErrorCode::PreflightRejected,
            "No files were selected",
        ));
    }
    // Parsed once, before any item is planned, so an unusable template is a single
    // whole-batch error attached to the template rather than a per-item surprise.
    Template::from_settings(&output.naming)?;

    // Resolve the output root once. `SameFolder` has none: each item's own directory is
    // the destination, which is what makes "compress in place, as derivatives" work.
    let output_root = match &output.location {
        OutputLocation::SameFolder => None,
        OutputLocation::Folder { root, .. } => Some(
            state
                .registry
                .read()
                .resolve(crate::state::HandleKind::OutputRoot, root)?,
        ),
    };
    let preserve_hierarchy = matches!(
        &output.location,
        OutputLocation::Folder {
            preserve_hierarchy: true,
            ..
        }
    );

    let mut planned = Vec::with_capacity(ids.len());
    for (index, id) in ids.iter().enumerate() {
        let entry = state.queue.read().get(id)?;
        // Re-authorise: the queue was filled minutes or hours ago.
        let source = state.registry.read().authorize_read(&entry.path)?;
        let item_settings = overrides
            .get(id)
            .cloned()
            .unwrap_or_else(|| settings.clone());

        let source_dir = source
            .parent()
            .map(PathBuf::from)
            .ok_or_else(|| DoError::internal("a source has no parent directory"))?;

        let dest_dir = match &output_root {
            None => source_dir.clone(),
            Some(root) => {
                if preserve_hierarchy {
                    // Mirror the path below the scan root the item came from. An item whose
                    // root is no longer registered (the user removed the folder) falls back
                    // to the flat layout rather than failing the batch.
                    let scan_root = state
                        .registry
                        .read()
                        .resolve(crate::state::HandleKind::ScanRoot, &entry.public.root)
                        .ok();
                    match scan_root
                        .and_then(|r| source_dir.strip_prefix(&r).ok().map(PathBuf::from))
                    {
                        Some(rel) => root.join(rel),
                        None => root.clone(),
                    }
                } else {
                    root.clone()
                }
            }
        };

        let info = entry.public.info.as_ref();
        let format = item_settings.encode.format();
        // How many outputs this item produces. One, unless the user asked for a file per
        // frame *and* the source is known to have more than one. The count comes from a
        // real inspection — `separate_files_frame_count` inspects the item first if it has
        // to — so a multi-page TIFF is never planned as a single output by accident, and a
        // still image is never planned with an empty `{index}` slot.
        let outputs = separate_files_outputs(info, &item_settings);
        let name = NameContext {
            source_stem: source
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            source_parent: source_dir
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            ext: format.default_extension().to_string(),
            format: format!("{format:?}").to_lowercase(),
            index: 0,
            // Dimensions come from a real inspection when there is one. An item the user
            // never opened has none, and `{width}`/`{height}` then render as 0 — visible in
            // the preflight preview of the name, rather than a fabricated number.
            width: info.map(|i| i.width).unwrap_or(0),
            height: info.map(|i| i.height).unwrap_or(0),
            quality: quality_token(&item_settings),
            counter: index as u64 + 1,
            now: chrono::Local::now(),
        };

        // One naming context per additional frame, differing only in `{index}`. If the
        // template has no `{index}` token they all render to the same name, and preflight
        // blocks the item with `duplicate_planned_name` — which is the correct answer, not
        // something to paper over by inventing a suffix.
        let extra_names: Vec<NameContext> = (1..outputs)
            .map(|frame| NameContext {
                index: frame,
                ..name.clone()
            })
            .collect();

        planned.push(Planned {
            item_id: id.clone(),
            source,
            settings: item_settings,
            dest_dir,
            name,
            extra_names,
            source_bytes: entry.public.size,
            source_mtime_ms: entry.public.mtime_ms,
        });
    }
    Ok(planned)
}

fn run_preflight(
    state: &AppState,
    planned: &[Planned],
    output: &OutputSettings,
) -> DoResult<do_fs::preflight::PreflightOutcome> {
    let template = output.naming.template.clone();
    // One entry per *output*, not per item: a separate-files export has to have every one
    // of its destinations name-checked, collision-checked and counted against free space.
    // `PreflightOutcome::planned` is an ordered `Vec`, so the repeated item id keeps the
    // frame order and `batch_start` can split it back into primary + extras.
    let mut items: Vec<PlannedItem> = Vec::with_capacity(planned.len());
    for p in planned {
        for name in std::iter::once(&p.name).chain(p.extra_names.iter()) {
            items.push(PlannedItem {
                item_id: p.item_id.clone(),
                source: p.source.clone(),
                dest_dir: p.dest_dir.clone(),
                name: name.clone(),
                template: template.clone(),
                // The only honest estimate available before any encode: assume the output
                // is no larger than the source. `DiskSpaceEstimate::basis` says exactly
                // this, and the UI shows that string rather than presenting the number as
                // a measurement. For a separate-files export each frame gets the same
                // bound, which over-estimates the total — the safe direction for a
                // free-space check.
                estimated_bytes: p.source_bytes,
            });
        }
    }
    let opts = PreflightOptions {
        collision: output.collision,
        scan_roots: state.registry.read().scan_roots(),
        recursive_scan: true,
        available_bytes_override: None,
    };
    Ok(do_fs::preflight::preflight(&items, &opts))
}

/// Everything that can be known about a planned batch before any pixel is touched.
#[tauri::command]
pub async fn preflight(
    state: State<'_, AppState>,
    ids: Vec<String>,
    settings: ExportSettings,
    overrides: HashMap<String, ExportSettings>,
    output: OutputSettings,
) -> DoResult<PreflightReport> {
    ensure_frame_counts_known(&state, &ids, &settings, &overrides).await;
    let planned = plan(&state, &ids, &settings, &overrides, &output)?;
    let outcome = run_preflight(&state, &planned, &output)?;
    Ok(outcome.report)
}

/// Start a batch. Returns as soon as the job is registered; work happens in the pool.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn batch_start(
    state: State<'_, AppState>,
    ids: Vec<String>,
    settings: ExportSettings,
    overrides: HashMap<String, ExportSettings>,
    masks: HashMap<String, ProtectionMasks>,
    output: OutputSettings,
    confirm_overwrites: bool,
) -> DoResult<JobStarted> {
    ensure_frame_counts_known(&state, &ids, &settings, &overrides).await;
    let planned = plan(&state, &ids, &settings, &overrides, &output)?;
    let outcome = run_preflight(&state, &planned, &output)?;

    if !outcome.report.overwrites.is_empty() && !confirm_overwrites {
        return Err(DoError::new(
            ErrorCode::PreflightRejected,
            format!(
                "{} existing file(s) would be replaced by this batch",
                outcome.report.overwrites.len()
            ),
        )
        .with_detail(outcome.report.overwrites.join("\n"))
        .with_suggestion(
            "Confirm the replacement, or change the collision policy to Skip, Rename or Backup.",
        ));
    }

    let by_id: HashMap<&str, &Planned> = planned.iter().map(|p| (p.item_id.as_str(), p)).collect();

    // `outcome.planned` is one entry per *output*, in plan order, so an item exporting five
    // frames as separate files appears five times. Group them back up: the first is the
    // primary destination and the rest are `extra_dests` in frame order.
    let mut grouped: Vec<(String, Vec<PathBuf>)> = Vec::new();
    for (item_id, dest) in &outcome.planned {
        match grouped.last_mut() {
            Some((id, dests)) if id == item_id => dests.push(dest.clone()),
            _ => grouped.push((item_id.clone(), vec![dest.clone()])),
        }
    }

    let mut items = Vec::with_capacity(grouped.len());
    for (item_id, dests) in &grouped {
        let Some(p) = by_id.get(item_id.as_str()) else {
            continue;
        };
        // Every destination is authorised again here, by the same authority that will be
        // asked at commit time. A planned path that is not writable is a batch-level
        // refusal, not a per-item surprise half way through — and that applies to each
        // additional file of a separate-files export too.
        let mut authorised = Vec::with_capacity(dests.len());
        for d in dests {
            authorised.push(state.registry.read().authorize_write(d)?);
        }
        let mut authorised = authorised.into_iter();
        let dest = authorised
            .next()
            .ok_or_else(|| DoError::internal("a planned item with no destination"))?;
        let extra_dests: Vec<PathBuf> = authorised.collect();
        items.push(do_scheduler::BatchItem {
            item_id: item_id.clone(),
            source: p.source.clone(),
            dest,
            extra_dests,
            settings: p.settings.clone(),
            masks: masks.get(item_id).cloned().unwrap_or_default(),
            source_bytes: p.source_bytes,
            source_mtime_ms: p.source_mtime_ms,
            source_digest: do_fs::writer::hash_file(&p.source)?,
            frame: None,
            reuse_cache_key: None,
        });
    }
    if items.is_empty() {
        let blocking: Vec<String> = outcome
            .report
            .issues
            .iter()
            .filter(|i| i.severity == PreflightSeverity::Error)
            .map(|i| format!("{}: {}", i.code, i.message))
            .collect();
        return Err(DoError::new(
            ErrorCode::PreflightRejected,
            "Every selected file was blocked before any work started",
        )
        .with_detail(blocking.join("\n")));
    }

    let spec = do_scheduler::BatchSpec {
        items,
        collision: output.collision,
        preserve_mtime: output.preserve_mtime,
        settings_json: serde_json::to_string(&settings)
            .map_err(|e| DoError::internal(format!("settings could not be recorded: {e}")))?,
        output_json: serde_json::to_string(&output).map_err(|e| {
            DoError::internal(format!("output settings could not be recorded: {e}"))
        })?,
    };
    let job_id = state.scheduler.start_batch(spec)?;
    Ok(JobStarted { job_id })
}

/// Authoritative snapshot of a job. Used to reconcile after a reload: the frontend replaces
/// its local state with this and ignores any event whose `seq` is at or below `last_seq`.
#[tauri::command]
pub fn batch_status(state: State<'_, AppState>, job_id: String) -> DoResult<JobStatus> {
    state.scheduler.batch_status(&job_id)
}

/// Cancel a batch: queued items stop immediately, running ones cooperatively.
#[tauri::command]
pub fn batch_cancel(state: State<'_, AppState>, job_id: String) -> DoResult<()> {
    state.scheduler.cancel_batch(&job_id)
}

/// Pause a batch **between files**. An item already being encoded runs to completion; that
/// is what the UI must say, and it is why this is not called "stop".
#[tauri::command]
pub fn batch_pause(state: State<'_, AppState>, job_id: String) -> DoResult<()> {
    state.scheduler.pause_batch(&job_id)
}

/// Resume a paused batch.
#[tauri::command]
pub fn batch_resume(state: State<'_, AppState>, job_id: String) -> DoResult<()> {
    state.scheduler.resume_batch(&job_id)
}

/// Start a new batch containing only the failed items of an earlier one.
#[tauri::command]
pub fn batch_retry_failed(state: State<'_, AppState>, job_id: String) -> DoResult<JobStarted> {
    let job_id = state.scheduler.retry_failed(&job_id)?;
    Ok(JobStarted { job_id })
}

/// Write a report for a job and return the path it was written to.
///
/// The location is chosen through the native save dialog, so the report is written where
/// the user says and nowhere else — the app has no output root of its own to put it in.
#[tauri::command]
pub async fn batch_report(
    state: State<'_, AppState>,
    job_id: String,
    format: ReportFormat,
) -> DoResult<String> {
    let body = state.scheduler.report(&job_id, format)?;
    let default_name = do_scheduler::report::default_file_name(&job_id, format);
    let (filter_name, ext) = match format {
        ReportFormat::Json => ("JSON report", "json"),
        ReportFormat::Csv => ("CSV report", "csv"),
    };
    let chosen = state
        .app
        .dialog()
        .file()
        .set_file_name(&default_name)
        .add_filter(filter_name, &[ext])
        .blocking_save_file();
    let Some(target) = chosen.and_then(|p| p.as_path().map(PathBuf::from)) else {
        return Err(DoError::canceled().with_detail("no report location was chosen"));
    };
    std::fs::write(&target, body.as_bytes())
        .map_err(|e| DoError::io(format!("the report could not be written: {e}")))?;
    Ok(do_fs::display_path(&target))
}

/// Every job the journal remembers, newest first.
#[tauri::command]
pub fn journal_list(state: State<'_, AppState>) -> DoResult<Vec<JobStatus>> {
    state.scheduler.journal_list()
}

/// Resume an interrupted job after revalidating each remaining source.
///
/// Items whose source changed since the job was recorded are **not** resumed: re-encoding a
/// file that is no longer the file the settings were chosen for would produce an output the
/// user never approved. They are reported in `revalidation` so the UI can offer to re-add
/// them explicitly.
#[tauri::command]
pub fn journal_resume(state: State<'_, AppState>, job_id: String) -> DoResult<ResumedJob> {
    let (job_id, revalidation) = state.scheduler.resume_from_journal(&job_id)?;
    Ok(ResumedJob {
        job_id,
        revalidation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_types::settings::{MultiImagePolicy, MultiImageSettings};

    fn info_with_frames(n: usize) -> do_types::inspect::ImageInfo {
        do_types::inspect::ImageInfo {
            format: do_types::Format::Tiff,
            variant: format!("{n}-page TIFF"),
            inspected_by: do_types::EngineId::Libvips,
            width: 64,
            height: 48,
            orientation: None,
            density: None,
            pixel_model: do_types::capability::PixelModel::Rgb,
            channels: 3,
            precision: do_types::capability::SamplePrecision::Int8,
            alpha: do_types::inspect::AlphaMode::None,
            icc: None,
            cicp: None,
            chroma: None,
            progressive: false,
            frames: (0..n)
                .map(|i| do_types::inspect::FrameInfo {
                    index: i as u32,
                    width: 64,
                    height: 48,
                    x: 0,
                    y: 0,
                    duration_ms: None,
                    disposal: None,
                    blend: None,
                })
                .collect(),
            is_animation: false,
            loop_count: None,
            layers: None,
            hdr_signaled: false,
            file_size: 4096,
            file_digest: "d".repeat(64),
            metadata: vec![],
            jxl_reconstruction_eligible: false,
            warnings: vec![],
        }
    }

    fn settings_with(policy: MultiImagePolicy) -> ExportSettings {
        ExportSettings {
            multi_image: MultiImageSettings { policy, index: 0 },
            ..ExportSettings::default()
        }
    }

    #[test]
    fn only_separate_files_plans_more_than_one_output() {
        let five = info_with_frames(5);
        // The two single-file policies produce one destination however many frames exist:
        // `PreserveAll` puts them all in one container and `SelectIndex` writes one frame.
        for policy in [MultiImagePolicy::PreserveAll, MultiImagePolicy::SelectIndex] {
            assert_eq!(
                separate_files_outputs(Some(&five), &settings_with(policy)),
                1,
                "{policy:?} must plan exactly one output"
            );
        }
        assert_eq!(
            separate_files_outputs(Some(&five), &settings_with(MultiImagePolicy::SeparateFiles)),
            5
        );
    }

    #[test]
    fn a_still_image_plans_one_output_even_under_separate_files() {
        let one = info_with_frames(1);
        assert_eq!(
            separate_files_outputs(Some(&one), &settings_with(MultiImagePolicy::SeparateFiles)),
            1,
            "a single-frame source must not gain an empty {{index}} slot"
        );
    }

    #[test]
    fn an_uninspected_item_plans_one_output_rather_than_a_guessed_count() {
        // `ensure_frame_counts_known` is what makes the count known. If it could not (an
        // unreadable file, say), planning one output means the export reports the real
        // problem with the real file instead of this step inventing a frame count.
        assert_eq!(
            separate_files_outputs(None, &settings_with(MultiImagePolicy::SeparateFiles)),
            1
        );
        assert_eq!(
            separate_files_outputs(None, &settings_with(MultiImagePolicy::PreserveAll)),
            1
        );
    }

    #[test]
    fn a_zero_frame_inspection_still_plans_one_output() {
        // Defensive: a decoder that reported no frames must not produce a zero-output plan,
        // which would silently drop the item instead of failing it.
        let none = info_with_frames(0);
        assert_eq!(
            separate_files_outputs(Some(&none), &settings_with(MultiImagePolicy::SeparateFiles)),
            1
        );
    }

    #[test]
    fn the_quality_token_comes_from_the_real_parameter() {
        // `{quality}` in a file name must match the encode, so it is read out of the
        // parameter rather than from a stored label.
        use do_types::params::{EncodeParams, JpegParams, JpegQuality};
        let jpeg = |quality| ExportSettings {
            encode: EncodeParams::Jpeg(JpegParams {
                quality,
                ..JpegParams::default()
            }),
            ..ExportSettings::default()
        };
        assert_eq!(
            quality_token(&jpeg(JpegQuality::Quality { value: 82 })),
            "q82"
        );
        assert_eq!(
            quality_token(&jpeg(JpegQuality::Distance { value: 1.5 })),
            "d1.5"
        );
    }

    #[test]
    fn a_format_with_no_quality_parameter_substitutes_its_compression_character() {
        // Never an invented number: a PNG has no quality dial, so `{quality}` renders the
        // contract instead.
        let s = ExportSettings {
            encode: do_types::params::EncodeParams::default_for(do_types::Format::Png)
                .expect("PNG is writable"),
            ..ExportSettings::default()
        };
        let token = quality_token(&s);
        assert!(
            token == "lossless" || token == "default",
            "unexpected token {token:?}"
        );
        assert!(
            !token.contains("q0"),
            "a fabricated quality number: {token}"
        );
    }
}
