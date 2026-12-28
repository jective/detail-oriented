//! Target search: "the smallest file that still meets this quality", driven from the app.
//!
//! # What is here and what is not
//!
//! The search **strategy** — the axis, the coarse bracket, the two bisections, the
//! neighbour verification, the budgets — lives in [`do_metrics::search`]. It depends on
//! nothing but `do-types` and is unit-tested against scripted encoders, so there is exactly
//! one implementation of the decision sequence in the tree and both hosts get the same
//! answers. This module is the **app-side host**: it turns each candidate into a real
//! preview request and a real metrics request through the worker pool, and owns request
//! ids, cancellation and the events the UI listens to.
//!
//! Until integration pass I1 this file carried a second, private bisection. That version
//! maintained the invariant "`lo` satisfies, `hi` fails" and therefore assumed the encoder
//! was monotone, which broke on the very first real two-sided run: with SSIMULACRA2 ≥ 70
//! under 200 000 bytes on `photo_synthetic_1024x768.png`, quality 75 scores 59.33 and
//! quality 100 is 534 499 bytes, so the feasible band (quality 91, 186 503 bytes, score
//! 74.30) falls entirely between two probes and a pure bisection reports `infeasible`.
//! [`do_metrics::search::run`]'s two-sided narrowing phase finds it. See
//! `docs/dev/handoffs.md` § "F → C2" and ADR 0007.
//!
//! # Why the app drives the loop and not the worker
//!
//! `do-protocol` has no `TargetSearch` request, deliberately (ADR 0007 § 2). A search is a
//! *loop* of ordinary preview and metrics requests, and keeping the loop here means:
//!
//! * every candidate goes through the same code path as an interactive preview, so what
//!   the search measures is exactly what the user will get;
//! * a worker that crashes on one candidate costs that candidate, not the search;
//! * cancellation, the candidate budget and the time budget are enforced in one place;
//! * the search competes fairly for workers instead of monopolising one.
//!
//! `do_pipeline::target` is the second, library-side host of the same strategy, for batch
//! use. It does not replace this one.
//!
//! # Honesty rules
//!
//! * A candidate's `bytes` is the byte count of a **complete encode**, taken from the
//!   preview's `byte_count`; [`exact_bytes`] refuses an estimate rather than reporting it
//!   as a measurement.
//! * `infeasible` is set when no measured candidate satisfied the constraints, and the
//!   candidates that came closest are still returned.
//! * The result never claims optimality — only "the best candidate actually measured".

use do_protocol::{Request, Response};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::metrics::{MetricScore, MetricsRequest, TargetSearchRequest, TargetSearchResult};
use do_types::preview::{ByteCount, PreviewFidelity, PreviewRequest};
use do_types::settings::ExportSettings;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

// The strategy's vocabulary is re-exported, not redefined: `commands::interactive` imports
// `Measure`/`Encoded` from here, and a second local copy of `QualityAxis` or `meets_floor`
// is exactly the drift that inverted quality constraints would come from.
pub use do_metrics::search::{
    axis_for, meets_floor, settings_at, Encoded, Measure, Probe, QualityAxis, COARSE_GRID,
    MAX_BISECTION_STEPS, MIN_INTERVAL, VERIFY_STEPS,
};

/// Run the search against a host.
///
/// A thin delegation to [`do_metrics::search::run`], kept as a named function here so the
/// app has one call site and the module documents which strategy it uses. Returns the
/// result even when nothing satisfied the constraints — that is what
/// [`TargetSearchResult::infeasible`] is for — and only errors when the search could not be
/// *attempted* (no quality axis, no constraints) or was cancelled.
pub fn search(req: &TargetSearchRequest, m: &mut dyn Measure) -> DoResult<TargetSearchResult> {
    do_metrics::search::run(req, m)
}

/// Build the preview request for one candidate.
pub fn preview_request_for(
    req: &TargetSearchRequest,
    request_id: u64,
    settings: &ExportSettings,
    source_path: Option<String>,
) -> PreviewRequest {
    PreviewRequest {
        request_id,
        item_id: req.item_id.clone(),
        settings: settings.clone(),
        // Exact fidelity: a target search that measured an approximation would be
        // measuring something the user is not going to receive.
        fidelity: PreviewFidelity::Exact,
        frame_index: 0,
        crop: None,
        max_edge: None,
        source_path,
    }
}

/// Build the metrics request for one measured candidate.
///
/// Fails when the preview did not return comparison buffers: a quality constraint that
/// cannot be measured must stop the search with a reason, never be scored against nothing.
pub fn metrics_request_for(
    req: &TargetSearchRequest,
    request_id: u64,
    encoded: &Encoded,
) -> DoResult<MetricsRequest> {
    let buffers = encoded.buffers.clone().ok_or_else(|| {
        DoError::new(
            ErrorCode::TargetInfeasible,
            "The preview did not return the buffers a quality measurement needs",
        )
        .with_detail(format!(
            "no MetricsBuffers alongside cache key {}",
            encoded.cache_key
        ))
        .with_suggestion(
            "Search on file size only, or update to a build whose preview returns \
             comparison buffers.",
        )
    })?;
    let metric = req.constraints.min_quality.map(|(m, _)| m);
    Ok(MetricsRequest {
        request_id,
        item_id: req.item_id.clone(),
        cache_key: encoded.cache_key.clone(),
        basis: req.constraints.basis,
        extent: do_types::metrics::AnalysisExtent::FullImage,
        metrics: metric.into_iter().collect(),
        // White, matching `do_pipeline::target::SEARCH_BACKGROUND` and the interactive
        // metrics panel, so a search and the panel agree about what they measured.
        background: do_types::metrics::CompositeBackground::White,
        // A target search wants numbers, not pictures: difference maps would be several
        // megabytes of scratch per candidate that nothing ever reads.
        difference_maps: Vec::new(),
        buffers: Some(buffers),
        map_amplification: None,
    })
}

/// Extract a complete-encode byte count from a preview result.
///
/// A preview that only produced an *estimate* is refused rather than used: the entire
/// premise of a size target is that the number is the number.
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

/// The search host backed by the real worker pool.
///
/// Each candidate is submitted as an ordinary [`Request::Preview`] and, when a quality
/// floor is set, an ordinary [`Request::Metrics`] — the same requests an interactive
/// preview issues, on the same lane, so what the search measures is exactly what an export
/// will produce.
///
/// This lives here rather than in `commands::interactive` so that the integration test
/// (`src-tauri/tests/real_worker_paths.rs`) drives the host the application uses instead of
/// a copy of it. It needs nothing from `AppState` beyond the scheduler.
pub struct PoolMeasure<'a> {
    scheduler: Arc<do_scheduler::Scheduler>,
    req: &'a TargetSearchRequest,
    source_path: String,
    cancel: Arc<AtomicBool>,
}

impl<'a> PoolMeasure<'a> {
    /// Build a host for one search.
    ///
    /// `source_path` is the already-authorised absolute path of the item's source.
    pub fn new(
        scheduler: Arc<do_scheduler::Scheduler>,
        req: &'a TargetSearchRequest,
        source_path: String,
        cancel: Arc<AtomicBool>,
    ) -> Self {
        Self {
            scheduler,
            req,
            source_path,
            cancel,
        }
    }

    fn run(&self, request: Request) -> DoResult<Response> {
        if self.cancelled() {
            return Err(DoError::canceled());
        }
        // Normal priority: a search is batch-shaped work, and running it in the interactive
        // lane would let it starve the preview the user is actually looking at.
        self.scheduler
            .pool()
            .submit_blocking(do_scheduler::Priority::Normal, request, None)
    }
}

impl Measure for PoolMeasure<'_> {
    fn preview(&mut self, settings: &ExportSettings) -> DoResult<Encoded> {
        let id = self.scheduler.next_request_id();
        let pr = preview_request_for(self.req, id, settings, Some(self.source_path.clone()));
        match self.run(Request::Preview(pr))? {
            Response::Previewed { result, .. } => {
                let bytes = exact_bytes(&result.byte_count)?;
                // The buffer handles stay scratch-relative here on purpose: they are going
                // straight back to a worker, not to the page, so publishing them as
                // artifacts would create handles nothing ever fetches or frees.
                let buffers = Some(do_types::metrics::MetricsBuffers {
                    output_display: result.output_display.clone(),
                    reference_display: result.reference_display.clone(),
                    original_display: result.original_display.clone(),
                    sdr_path: if result.sdr_rendering_of_hdr {
                        do_types::metrics::SdrPathStatus::HdrMappedToSdr {
                            policy: "the HDR policy in these export settings".to_string(),
                        }
                    } else {
                        do_types::metrics::SdrPathStatus::Sdr
                    },
                    region_rect: None,
                });
                Ok(Encoded {
                    bytes,
                    cache_key: result.cache_key,
                    buffers,
                })
            }
            Response::Error(e) => Err(e),
            other => Err(unexpected("a search candidate", &other)),
        }
    }

    fn metrics(&mut self, encoded: &Encoded) -> DoResult<Vec<MetricScore>> {
        let id = self.scheduler.next_request_id();
        let mr = metrics_request_for(self.req, id, encoded)?;
        match self.run(Request::Metrics(mr))? {
            Response::Measured { result, .. } => Ok(result.scores),
            Response::Error(e) => Err(e),
            other => Err(unexpected("a candidate measurement", &other)),
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}

/// The error for a worker answer that does not belong to the request that was sent.
///
/// Same shape as `commands::queue::unexpected`, restated here so `target` does not depend
/// on the command layer (the integration test builds a `PoolMeasure` with no `AppState` at
/// all).
fn unexpected(what: &str, response: &Response) -> DoError {
    DoError::internal(format!(
        "the worker answered {what} with an unexpected response"
    ))
    .with_detail(format!("{response:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_types::metrics::{ComparisonBasis, MetricId, TargetConstraints, TargetSearchRequest};
    use do_types::params::{
        AvifParams, EncodeParams, JpegQuality, JxlMode, JxlParams, PngParams, WebpParams,
    };
    use do_types::EngineId;

    fn base(encode: EncodeParams) -> ExportSettings {
        ExportSettings {
            encode,
            ..ExportSettings::default()
        }
    }

    fn request(c: TargetConstraints, settings: ExportSettings) -> TargetSearchRequest {
        TargetSearchRequest {
            request_id: 1,
            item_id: "i".into(),
            base_settings: settings,
            constraints: c,
        }
    }

    fn constraints(
        max_bytes: Option<u64>,
        min_quality: Option<(MetricId, f64)>,
    ) -> TargetConstraints {
        TargetConstraints {
            max_bytes,
            min_quality,
            max_candidates: 10,
            max_seconds: 30,
            basis: ComparisonBasis::CompressionOnly,
        }
    }

    fn score(value: f64) -> MetricScore {
        MetricScore {
            metric: MetricId::Ssimulacra2,
            value,
            secondary: None,
            engine: EngineId::Builtin,
            engine_version: "fake".into(),
            direction: do_metrics::HIGHER_IS_BETTER.into(),
            extent: do_types::metrics::AnalysisExtent::FullImage,
            convention: "test".into(),
            components: vec![],
            note: None,
        }
    }

    /// A synthetic encoder whose size and quality are both monotone in `t`, so the
    /// strategy's decisions can be checked exactly.
    ///
    /// `curve` may override either number for a given `t`, which is how the non-monotone
    /// case below is scripted.
    struct FakeEncoder {
        /// bytes = floor + span * t
        floor: u64,
        span: u64,
        probes: Vec<f64>,
        cancel_after: Option<usize>,
        /// `(bytes, score)` for a probe at `t`, when the linear default is not wanted.
        curve: Option<fn(f64) -> (u64, f64)>,
    }

    impl FakeEncoder {
        fn t_of(&self, settings: &ExportSettings) -> f64 {
            match &settings.encode {
                EncodeParams::Avif(p) => p.quality as f64 / 100.0,
                EncodeParams::Webp(p) => p.quality as f64 / 100.0,
                EncodeParams::Jxl(p) => 1.0 - (p.distance as f64 / 25.0),
                EncodeParams::Jpeg(p) => match p.quality {
                    JpegQuality::Quality { value } => (value as f64 - 1.0) / 99.0,
                    JpegQuality::Distance { value } => 1.0 - (value as f64 / 25.0),
                },
                _ => 0.0,
            }
        }
    }

    impl Measure for FakeEncoder {
        fn preview(&mut self, settings: &ExportSettings) -> DoResult<Encoded> {
            let t = self.t_of(settings);
            self.probes.push(t);
            let bytes = match self.curve {
                Some(f) => f(t).0,
                None => self.floor + (self.span as f64 * t).round() as u64,
            };
            Ok(Encoded {
                bytes,
                cache_key: format!("k{}", self.probes.len()),
                buffers: None,
            })
        }
        fn metrics(&mut self, _encoded: &Encoded) -> DoResult<Vec<MetricScore>> {
            let t = *self.probes.last().unwrap_or(&0.0);
            let value = match self.curve {
                Some(f) => f(t).1,
                None => 100.0 * t,
            };
            Ok(vec![score(value)])
        }
        fn cancelled(&self) -> bool {
            self.cancel_after
                .map(|n| self.probes.len() >= n)
                .unwrap_or(false)
        }
    }

    fn encoder() -> FakeEncoder {
        FakeEncoder {
            floor: 1_000,
            span: 9_000,
            probes: Vec::new(),
            cancel_after: None,
            curve: None,
        }
    }

    #[test]
    fn the_axis_is_chosen_per_format_and_refused_where_there_is_none() {
        assert_eq!(
            axis_for(&base(EncodeParams::Avif(AvifParams::default()))).unwrap(),
            QualityAxis::AvifQuality
        );
        assert_eq!(
            axis_for(&base(EncodeParams::Jxl(JxlParams {
                mode: JxlMode::VarDct,
                ..Default::default()
            })))
            .unwrap(),
            QualityAxis::JxlDistance
        );
        // Plain PNG has no quality knob to search on, and saying so is the honest answer.
        let e = axis_for(&base(EncodeParams::Png(PngParams::default()))).unwrap_err();
        assert_eq!(e.code, ErrorCode::TargetInfeasible);
        assert!(e.suggestion.is_some());
        // Nor does a mode that is lossless by construction.
        let lossless = base(EncodeParams::Avif(AvifParams {
            lossless: true,
            ..Default::default()
        }));
        assert_eq!(
            axis_for(&lossless).unwrap_err().code,
            ErrorCode::TargetInfeasible
        );
    }

    #[test]
    fn distance_axes_are_inverted_so_higher_t_is_always_better() {
        let s = base(EncodeParams::Jxl(JxlParams {
            mode: JxlMode::VarDct,
            ..Default::default()
        }));
        let worst = settings_at(&s, QualityAxis::JxlDistance, 0.0);
        let best = settings_at(&s, QualityAxis::JxlDistance, 1.0);
        let (EncodeParams::Jxl(w), EncodeParams::Jxl(b)) = (&worst.encode, &best.encode) else {
            panic!("format changed");
        };
        assert!(w.distance > b.distance, "{} vs {}", w.distance, b.distance);
        // The shared axis stops at the smallest distance the tools accept (0.01), not at
        // 0, because distance 0 means "mathematically lossless" in libjxl and that is a
        // different contract, not the top of a lossy ramp.
        assert_eq!(b.distance, 0.01);
        assert_eq!(w.distance, 25.0);
    }

    #[test]
    fn avif_alpha_quality_follows_colour_rather_than_being_left_at_the_default() {
        let s = base(EncodeParams::Avif(AvifParams::default()));
        let low = settings_at(&s, QualityAxis::AvifQuality, 0.1);
        let EncodeParams::Avif(p) = &low.encode else {
            panic!()
        };
        assert_eq!(p.quality, p.alpha_quality);
    }

    #[test]
    fn a_size_target_converges_on_the_largest_encode_that_fits() {
        let c = constraints(Some(5_000), None);
        let s = base(EncodeParams::Avif(AvifParams::default()));
        let mut enc = encoder();
        let r = search(&request(c.clone(), s), &mut enc).unwrap();
        assert!(!r.infeasible, "{:?}", r.notes);
        let best = r.best.expect("a feasible candidate");
        assert!(best.bytes <= 5_000, "{}", best.bytes);
        // The refinement must land close to the boundary, not merely somewhere legal.
        assert!(best.bytes > 4_500, "converged poorly: {}", best.bytes);
        assert!(best.feasible);
        assert!(r.candidates.len() >= 3);
    }

    #[test]
    fn a_quality_floor_alone_takes_the_axis_to_the_top_and_says_nothing_was_above_it() {
        let c = constraints(None, Some((MetricId::Ssimulacra2, 80.0)));
        let s = base(EncodeParams::Webp(WebpParams::default()));
        let mut enc = encoder();
        let r = search(&request(c, s), &mut enc).unwrap();
        // With no size budget nothing pushes back on quality, so the best measured
        // candidate is the top of the axis — and the notes say the verification phase had
        // nothing above it to compare against, rather than claiming a proven optimum.
        assert!(!r.infeasible);
        let best = r.best.expect("a feasible candidate");
        assert!(best.feasible);
        assert!(
            r.notes
                .iter()
                .any(|n| n.contains("best this format offers")),
            "{:?}",
            r.notes
        );
    }

    #[test]
    fn an_impossible_size_target_is_reported_as_infeasible_with_the_evidence() {
        let c = constraints(Some(10), None);
        let s = base(EncodeParams::Avif(AvifParams::default()));
        let mut enc = encoder(); // floor is 1000 bytes: nothing can fit in 10
        let r = search(&request(c, s), &mut enc).unwrap();
        assert!(r.infeasible);
        assert!(r.best.is_none());
        // The bracketing grid is probed before the verdict, because the shared strategy
        // does not assume the size curve is monotone; every failing probe is still
        // reported so the user can see how far off the budget was.
        assert!(!r.candidates.is_empty());
        assert!(r.candidates.iter().all(|c| !c.feasible));
        assert!(
            r.notes.iter().any(|n| n.contains("lowest quality")),
            "{:?}",
            r.notes
        );
    }

    #[test]
    fn both_constraints_together_can_be_mutually_impossible_and_say_so() {
        // Fits in 2000 bytes only below t≈0.11, but needs quality 80 which is t=0.8.
        let c = constraints(Some(2_000), Some((MetricId::Ssimulacra2, 80.0)));
        let s = base(EncodeParams::Avif(AvifParams::default()));
        let mut enc = encoder();
        let r = search(&request(c, s), &mut enc).unwrap();
        assert!(r.infeasible, "{r:?}");
        assert!(r.best.is_none());
        assert!(r.candidates.iter().all(|c| !c.feasible));
    }

    #[test]
    fn a_search_with_no_constraints_at_all_is_refused_rather_than_guessed() {
        let c = constraints(None, None);
        let s = base(EncodeParams::Avif(AvifParams::default()));
        let e = search(&request(c, s), &mut encoder()).unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
    }

    #[test]
    fn the_candidate_budget_is_honoured() {
        let mut c = constraints(Some(5_000), None);
        c.max_candidates = 3;
        let s = base(EncodeParams::Avif(AvifParams::default()));
        let mut enc = encoder();
        let r = search(&request(c, s), &mut enc).unwrap();
        assert!(r.candidates.len() <= 3, "{}", r.candidates.len());
        assert!(
            r.notes.iter().any(|n| n.contains("candidate budget")),
            "{:?}",
            r.notes
        );
    }

    #[test]
    fn cancellation_stops_the_search_immediately() {
        let c = constraints(Some(5_000), None);
        let s = base(EncodeParams::Avif(AvifParams::default()));
        let mut enc = encoder();
        enc.cancel_after = Some(2);
        let e = search(&request(c, s), &mut enc).unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
    }

    #[test]
    fn a_quality_floor_with_no_measurement_is_never_treated_as_met() {
        let c = constraints(None, Some((MetricId::Ssimulacra2, 50.0)));
        let p = Probe {
            t: 1.0,
            settings: base(EncodeParams::Avif(AvifParams::default())),
            bytes: 1,
            cache_key: "k".into(),
            scores: vec![], // the metric was never measured
            elapsed_ms: 0,
        };
        assert!(!p.meets_quality(&c));
        assert!(!p.satisfies(&c));
    }

    #[test]
    fn lower_is_better_metrics_are_compared_the_right_way_round() {
        let mut s = score(1.5);
        s.metric = MetricId::Butteraugli;
        // The direction tokens are a contract between this crate and `do-metrics`; if they
        // ever drift apart every quality constraint in the app silently inverts, so the
        // constants are used rather than string literals.
        s.direction = do_metrics::LOWER_IS_BETTER.into();
        assert!(meets_floor(&s, 2.0), "1.5 is better than a 2.0 ceiling");
        assert!(!meets_floor(&s, 1.0));
        s.direction = do_metrics::HIGHER_IS_BETTER.into();
        assert!(!meets_floor(&s, 2.0));
        assert!(meets_floor(&s, 1.0));
    }

    #[test]
    fn an_estimated_byte_count_is_refused_as_a_measurement() {
        assert_eq!(exact_bytes(&ByteCount::Exact { bytes: 7 }).unwrap(), 7);
        let e = exact_bytes(&ByteCount::Estimate {
            bytes: 7,
            basis_note_index: 0,
        })
        .unwrap_err();
        assert_eq!(
            exact_bytes(&ByteCount::Pending).unwrap_err().code,
            ErrorCode::TargetInfeasible
        );
        assert_eq!(e.code, ErrorCode::TargetInfeasible);
    }

    /// The regression that motivated adopting the shared strategy.
    ///
    /// The scripted curve is the shape F measured on the first real two-sided run: the
    /// feasible band is narrow and sits **between** two points of the coarse grid, so
    /// every probe the grid takes is either small-but-too-low-scoring or
    /// good-enough-but-too-big. The bisection this file used to carry maintained "`lo`
    /// satisfies, `hi` fails" and never had a satisfying `lo` to start from, so it
    /// reported `infeasible`. The two-sided narrowing phase finds the band.
    #[test]
    fn the_app_side_search_finds_a_feasible_band_between_two_grid_points() {
        // Size and score both rise with quality. Under the budget of 200 000 bytes the
        // grid sees q0 (t=0.0), q25, q50, q75 and q100:
        //
        //   t     bytes     score   fits?   scores?
        //   0.00   16 000     8.0    yes      no
        //   0.25   60 000    38.0    yes      no
        //   0.50  100 000    52.0    yes      no
        //   0.75  150 000    59.3    yes      no
        //   1.00  534 499   100.0    no       yes
        //
        // The feasible band is roughly t ∈ [0.90, 0.93] — between the 0.75 and 1.00 grid
        // points, and invisible to a one-sided bisection.
        fn curve(t: f64) -> (u64, f64) {
            let bytes = if t <= 0.90 {
                (16_000.0 + t * 178_000.0).round() as u64
            } else {
                // A steep final ramp, exactly why the top of the axis is far over budget.
                (176_200.0 + (t - 0.90) * 3_600_000.0).round() as u64
            };
            let score = if t <= 0.75 {
                8.0 + t * 68.4
            } else {
                59.3 + (t - 0.75) * 162.8
            };
            (bytes, score)
        }

        let mut c = constraints(Some(200_000), Some((MetricId::Ssimulacra2, 70.0)));
        c.max_candidates = 24;
        let s = base(EncodeParams::Jpeg(do_types::params::JpegParams::default()));
        let mut enc = FakeEncoder {
            floor: 0,
            span: 0,
            probes: Vec::new(),
            cancel_after: None,
            curve: Some(curve),
        };
        let r = search(&request(c.clone(), s), &mut enc).unwrap();

        assert!(
            !r.infeasible,
            "the two-sided phase did not find the band: {:#?}",
            r.notes
        );
        let best = r.best.expect("a feasible candidate");
        assert!(best.bytes <= 200_000, "over budget: {}", best.bytes);
        let measured = best
            .scores
            .iter()
            .find(|s| s.metric == MetricId::Ssimulacra2)
            .expect("the floor was measured, not assumed")
            .value;
        assert!(measured >= 70.0, "under the floor: {measured}");
        // The winner is above every grid point below it, i.e. genuinely inside the band
        // the grid straddled.
        let do_types::params::EncodeParams::Jpeg(p) = &best.settings.encode else {
            panic!("the format changed")
        };
        let JpegQuality::Quality { value } = p.quality else {
            panic!("the axis changed")
        };
        assert!(value > 75, "not inside the band: quality {value}");
        // And the search says why it had to narrow from both sides.
        assert!(
            r.notes.iter().any(|n| n.contains("opposite directions")),
            "{:?}",
            r.notes
        );
    }
}
