//! Optimize-to-Target driven through the pipeline.
//!
//! # What is here and what is not
//!
//! The search *strategy* — the axis, the bracketing, the bisection, the neighbour
//! verification, the budgets — lives in [`do_metrics::search`], which depends on nothing but
//! `do-types` and is unit-tested against scripted encoders. This module is the **host**: it
//! turns each candidate into a real complete encode through [`crate::preview`] and a real
//! measurement through [`do_metrics::measure_with`].
//!
//! There is deliberately one search in the tree, with two hosts:
//!
//! | host | where | why |
//! |------|-------|-----|
//! | [`search`] | here | one worker request per search; the loop runs beside the pipeline |
//! | `src-tauri/src/target.rs` | the app | the loop runs as ordinary preview + metrics requests, so each candidate takes exactly the interactive code path and one crashed candidate costs one candidate |
//!
//! The app's host is the one wired up today (see `docs/dev/handoffs.md` § F). This one
//! exists so a batch job can run a search without round-tripping through the UI process,
//! and so the strategy has a second host proving it is not entangled with either.
//!
//! # Exactness
//!
//! Every candidate is a [`PreviewFidelity::Exact`] preview: the full image encoded with the
//! candidate's settings, metadata muxed, then decoded again. A size target measured from an
//! approximate encode would be a target on a file the user is never going to receive, so
//! [`exact_bytes`] refuses an estimate rather than using it.
//!
//! The winning candidate's `cache_key` is reusable by export. Reuse must still go through
//! [`crate::cachekey::verify_identity`]: the key is only a claim about identity until the
//! current inputs are hashed and compared.

use do_metrics::search::{Encoded, Measure};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::metrics::{
    AnalysisExtent, CompositeBackground, MetricScore, MetricsBuffers, MetricsRequest,
    SdrPathStatus, TargetSearchRequest, TargetSearchResult,
};
use do_types::preview::{ByteCount, PreviewFidelity, PreviewRequest, PreviewResult};
use do_types::settings::ExportSettings;
use std::path::Path;

// The strategy's public vocabulary is re-exported so a caller needs one import and both
// hosts are guaranteed to be talking about the same axis.
pub use do_metrics::search::{
    axis_for, meets_floor, settings_at, Probe, QualityAxis, COARSE_GRID, MAX_BISECTION_STEPS,
    MIN_INTERVAL, VERIFY_STEPS,
};

/// Background used when a candidate has transparency and a quality floor must be measured.
///
/// White, matching the app's own comparison default, so a search and the interactive
/// metrics panel agree about what they measured. It is stated in every score's
/// `convention`, so the choice is never invisible.
pub const SEARCH_BACKGROUND: CompositeBackground = CompositeBackground::White;

/// Run a target search, encoding and measuring each candidate through the pipeline.
///
/// `path` is the already-authorised absolute source path. The request's
/// `base_settings.encode` supplies everything except the one quality parameter the search
/// varies.
///
/// Errors only when the search could not be attempted — no quality axis for this format, no
/// constraints at all — or when it was cancelled. A search that simply could not meet the
/// constraints returns a result with `infeasible` set and every measured candidate listed.
pub fn search(
    env: &mut crate::Env<'_>,
    path: &Path,
    req: &TargetSearchRequest,
) -> DoResult<TargetSearchResult> {
    let mut host = PipelineHost {
        env,
        path,
        req,
        next_request_id: req.request_id.saturating_mul(1_000).saturating_add(1),
        last: None,
    };
    do_metrics::search::run(req, &mut host)
}

/// The pipeline's implementation of the strategy's host.
struct PipelineHost<'e, 'a> {
    env: &'e mut crate::Env<'a>,
    path: &'e Path,
    req: &'e TargetSearchRequest,
    /// Request ids for the previews and measurements this search issues. Derived from the
    /// search's own id so a log line can be traced back to the search that caused it.
    next_request_id: u64,
    /// The preview behind the most recent [`Measure::preview`], kept so
    /// [`Measure::metrics`] can hand the same buffers to the metrics pass without
    /// re-encoding.
    last: Option<PreviewResult>,
}

impl PipelineHost<'_, '_> {
    fn next_id(&mut self) -> u64 {
        let id = self.next_request_id;
        self.next_request_id = self.next_request_id.saturating_add(1);
        id
    }
}

impl Measure for PipelineHost<'_, '_> {
    fn preview(&mut self, settings: &ExportSettings) -> DoResult<Encoded> {
        let request_id = self.next_id();
        let pr = preview_request_for(self.req, request_id, settings, self.path);
        let result = crate::preview(self.env, self.path, &pr)?;
        let bytes = exact_bytes(&result.byte_count)?;
        let buffers = buffers_from(&result);
        let encoded = Encoded {
            bytes,
            cache_key: result.cache_key.clone(),
            buffers,
        };
        self.last = Some(result);
        Ok(encoded)
    }

    fn metrics(&mut self, encoded: &Encoded) -> DoResult<Vec<MetricScore>> {
        let request_id = self.next_id();
        let req = metrics_request_for(self.req, request_id, encoded)?;
        let inputs = encoded
            .buffers
            .as_ref()
            .expect("metrics_request_for already refused a candidate with no buffers");
        let cancel = self.env.cancel.clone();
        let result = do_metrics::measure_with(
            &self.env.native_dir,
            &self.env.scratch_dir,
            &req,
            inputs,
            &move || cancel.is_cancelled(),
        )?;
        Ok(result.scores)
    }

    fn cancelled(&self) -> bool {
        self.env.cancel.is_cancelled()
    }
}

/// Build the preview request for one candidate.
///
/// Always [`PreviewFidelity::Exact`] with no crop and no edge limit: a target search that
/// measured a reduced or cropped encode would be measuring something else.
pub fn preview_request_for(
    req: &TargetSearchRequest,
    request_id: u64,
    settings: &ExportSettings,
    path: &Path,
) -> PreviewRequest {
    PreviewRequest {
        request_id,
        item_id: req.item_id.clone(),
        settings: settings.clone(),
        fidelity: PreviewFidelity::Exact,
        frame_index: 0,
        crop: None,
        max_edge: None,
        source_path: Some(path.to_string_lossy().into_owned()),
    }
}

/// Collect the three comparison buffers a metrics pass needs out of a preview result.
///
/// `None` when the preview produced no encoded artifact, which is how an approximate
/// preview is distinguished: without it there is nothing to measure that corresponds to a
/// file the user would receive.
pub fn buffers_from(result: &PreviewResult) -> Option<MetricsBuffers> {
    // No encoded artifact means an approximate preview, and its buffers describe an image
    // the user will not receive.
    result.encoded_artifact.as_ref()?;
    Some(MetricsBuffers {
        output_display: result.output_display.clone(),
        reference_display: result.reference_display.clone(),
        original_display: result.original_display.clone(),
        // The preview reports whether it delivered an SDR rendering of an HDR source. It
        // does not report *which* policy produced it, and this module will not invent a
        // name: the note says the settings are the authority.
        sdr_path: if result.sdr_rendering_of_hdr {
            SdrPathStatus::HdrMappedToSdr {
                policy: "the HDR policy in these export settings".to_string(),
            }
        } else {
            SdrPathStatus::Sdr
        },
        region_rect: None,
    })
}

/// Build the metrics request for one measured candidate.
///
/// Fails when the candidate has no comparison buffers: a quality constraint that cannot be
/// measured must stop the search with a reason, never be scored against nothing.
pub fn metrics_request_for(
    req: &TargetSearchRequest,
    request_id: u64,
    encoded: &Encoded,
) -> DoResult<MetricsRequest> {
    let buffers = encoded.buffers.clone().ok_or_else(|| {
        DoError::new(
            ErrorCode::TargetInfeasible,
            "The preview did not produce the buffers a quality measurement needs",
        )
        .with_detail(format!(
            "no comparison buffers alongside cache key {}. An approximate preview returns \
             no encoded artifact, and its buffers describe an image the user will not \
             receive.",
            encoded.cache_key
        ))
        .with_suggestion("Search on file size only, or target a format the app can encode exactly.")
    })?;
    Ok(MetricsRequest {
        request_id,
        item_id: req.item_id.clone(),
        cache_key: encoded.cache_key.clone(),
        basis: req.constraints.basis,
        extent: AnalysisExtent::FullImage,
        // Only the metric the floor names. Measuring the others would cost two process
        // spawns per candidate for numbers no constraint reads.
        metrics: req
            .constraints
            .min_quality
            .map(|(m, _)| m)
            .into_iter()
            .collect(),
        background: SEARCH_BACKGROUND,
        // A search wants numbers, not pictures: difference maps would be several megabytes
        // of scratch per candidate that nothing ever reads.
        difference_maps: Vec::new(),
        buffers: Some(buffers),
        map_amplification: None,
    })
}

/// Extract a complete-encode byte count from a preview result.
///
/// An *estimate* is refused rather than used: the entire premise of a size target is that
/// the number is the number.
pub fn exact_bytes(count: &ByteCount) -> DoResult<u64> {
    match count {
        ByteCount::Exact { bytes } => Ok(*bytes),
        other => Err(DoError::new(
            ErrorCode::TargetInfeasible,
            "The preview did not produce a complete encode, so its size cannot be trusted \
             as a target measurement",
        )
        .with_detail(format!("byte count was {other:?}, not an exact encode"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_types::metrics::{ComparisonBasis, MetricId, TargetConstraints};
    use do_types::params::{AvifParams, EncodeParams};
    use do_types::preview::{PixelBufferDesc, SampleFormat};

    fn req() -> TargetSearchRequest {
        TargetSearchRequest {
            request_id: 7,
            item_id: "item".into(),
            base_settings: ExportSettings {
                encode: EncodeParams::Avif(AvifParams::default()),
                ..ExportSettings::default()
            },
            constraints: TargetConstraints {
                max_bytes: Some(1_000),
                min_quality: Some((MetricId::Ssimulacra2, 80.0)),
                max_candidates: 8,
                max_seconds: 30,
                basis: ComparisonBasis::TotalProcessingChange,
            },
        }
    }

    fn desc(handle: &str) -> PixelBufferDesc {
        PixelBufferDesc {
            handle: handle.into(),
            width: 4,
            height: 4,
            channels: 4,
            format: SampleFormat::U8,
            stride: 16,
            premultiplied: false,
            interpretation: "srgb8-display".into(),
        }
    }

    fn preview_result(encoded_artifact: Option<&str>, hdr: bool) -> PreviewResult {
        PreviewResult {
            request_id: 1,
            item_id: "item".into(),
            fidelity: PreviewFidelity::Exact,
            cache_key: "key".into(),
            encoded_artifact: encoded_artifact.map(str::to_owned),
            byte_count: ByteCount::Exact { bytes: 900 },
            notes: vec![],
            output_display: desc("out.rgba"),
            reference_display: desc("ref.rgba"),
            original_display: desc("orig.rgba"),
            // Source-referred buffers are not produced by the pipeline in this build, so a
            // linear-light metric has no inputs to run on. See `docs/user/metrics.md`
            // § "The linear path".
            output_samples: None,
            reference_samples: None,
            changes: Default::default(),
            elapsed_ms: 1,
            sdr_rendering_of_hdr: hdr,
        }
    }

    /// A candidate preview is always an exact, whole-image encode. Anything else would
    /// measure a file the user is not going to get.
    #[test]
    fn candidate_previews_are_exact_and_uncropped() {
        let r = req();
        let pr = preview_request_for(&r, 42, &r.base_settings, Path::new("C:/src/a.png"));
        assert_eq!(pr.fidelity, PreviewFidelity::Exact);
        assert!(pr.crop.is_none());
        assert!(pr.max_edge.is_none());
        assert_eq!(pr.request_id, 42);
        assert_eq!(pr.item_id, "item");
        assert_eq!(pr.source_path.as_deref(), Some("C:/src/a.png"));
    }

    #[test]
    fn an_estimated_byte_count_is_refused_as_a_measurement() {
        assert_eq!(exact_bytes(&ByteCount::Exact { bytes: 7 }).unwrap(), 7);
        for c in [
            ByteCount::Estimate {
                bytes: 7,
                basis_note_index: 0,
            },
            ByteCount::Pending,
        ] {
            assert_eq!(
                exact_bytes(&c).unwrap_err().code,
                ErrorCode::TargetInfeasible
            );
        }
    }

    /// An approximate preview returns no encoded artifact; without one there are no
    /// buffers, and a quality floor is refused rather than scored against nothing.
    #[test]
    fn a_preview_with_no_artifact_yields_no_buffers_and_refuses_a_quality_floor() {
        assert!(buffers_from(&preview_result(None, false)).is_none());
        let encoded = Encoded {
            bytes: 900,
            cache_key: "key".into(),
            buffers: None,
        };
        let e = metrics_request_for(&req(), 1, &encoded).unwrap_err();
        assert_eq!(e.code, ErrorCode::TargetInfeasible);
        assert!(e.detail.unwrap().contains("key"));
        assert!(e.suggestion.is_some());
    }

    #[test]
    fn buffers_carry_all_three_references_and_the_hdr_status() {
        let b = buffers_from(&preview_result(Some("art.avif"), false)).unwrap();
        assert_eq!(b.output_display.handle, "out.rgba");
        assert_eq!(b.reference_display.handle, "ref.rgba");
        assert_eq!(b.original_display.handle, "orig.rgba");
        assert_eq!(b.sdr_path, SdrPathStatus::Sdr);

        let b = buffers_from(&preview_result(Some("art.avif"), true)).unwrap();
        assert!(matches!(b.sdr_path, SdrPathStatus::HdrMappedToSdr { .. }));
    }

    /// The metrics request must ask for exactly the metric the floor names, on the basis
    /// the constraints name, over the whole image, with no maps.
    #[test]
    fn the_metrics_request_asks_only_for_what_the_constraint_reads() {
        let r = req();
        let encoded = Encoded {
            bytes: 900,
            cache_key: "key".into(),
            buffers: buffers_from(&preview_result(Some("art.avif"), false)),
        };
        let mr = metrics_request_for(&r, 5, &encoded).unwrap();
        assert_eq!(mr.metrics, vec![MetricId::Ssimulacra2]);
        assert_eq!(mr.basis, ComparisonBasis::TotalProcessingChange);
        assert_eq!(mr.extent, AnalysisExtent::FullImage);
        assert!(mr.difference_maps.is_empty());
        assert_eq!(mr.background, SEARCH_BACKGROUND);
        assert!(mr.buffers.is_some());

        // With no quality floor, no metric is requested at all.
        let mut r2 = r.clone();
        r2.constraints.min_quality = None;
        let mr = metrics_request_for(&r2, 5, &encoded).unwrap();
        assert!(mr.metrics.is_empty());
    }

    /// The re-exports must resolve to the one strategy, not to a copy: the axis chosen here
    /// has to be the axis `do_metrics::search` would choose.
    #[test]
    fn the_re_exported_strategy_is_the_one_in_do_metrics() {
        let r = req();
        assert_eq!(
            axis_for(&r.base_settings).unwrap(),
            do_metrics::search::axis_for(&r.base_settings).unwrap()
        );
        assert_eq!(
            settings_at(&r.base_settings, QualityAxis::AvifQuality, 0.5),
            do_metrics::search::settings_at(&r.base_settings, QualityAxis::AvifQuality, 0.5)
        );
    }
}
