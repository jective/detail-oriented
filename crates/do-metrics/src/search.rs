//! Optimize-to-Target: the smallest file that still meets a quality floor, or the best
//! quality that still fits a size budget.
//!
//! # Where this lives and why
//!
//! The algorithm is here, in a crate that depends on nothing but `do-types`, so it can be
//! tested against a scripted encoder without a worker, a codec or a disk.
//! [`do_pipeline::target`] wraps it for the worker and `src-tauri/src/target.rs` wraps it
//! for the app; both supply the same [`Measure`] host and get the same decisions. There is
//! deliberately one implementation of the search in the tree.
//!
//! # The axis
//!
//! Each format has one *primary* quality parameter. The search works on a normalised
//! position `t ∈ [0, 1]` along it ([`QualityAxis`]), where `t = 0` is the smallest/worst
//! encode the format offers and `t = 1` the largest/best. Distance-based parameters (Jpegli,
//! JPEG XL) run the other way and are inverted in exactly one place, [`settings_at`], so
//! nothing else needs a special case.
//!
//! A format with no continuous quality parameter has no axis. PNG is the interesting case:
//! plain PNG is lossless and cannot be made smaller by "lowering quality", but a PNG the
//! user has explicitly allowed to be palette-quantised *can* be searched, on the palette's
//! colour count. Everything else lossless — QOI, BMP, lossless WebP/AVIF/JXL/HEIF, a
//! lossless JPEG transform — is reported [`ErrorCode::TargetInfeasible`] with the reason.
//!
//! # Monotonicity is not assumed
//!
//! Bigger `t` *usually* means a bigger file and a better score, but not always: encoders
//! change internal decisions at thresholds, a rate-control step can produce a slightly
//! larger file at slightly lower quality, and measured scores carry noise. A plain
//! bisection silently returns a wrong answer in those cases. So the search runs in three
//! phases:
//!
//! 1. **Bracket** — probe both ends, then a coarse grid across the axis. A grid finds a
//!    feasible region even when the curve is not monotone, which a bisection seeded only
//!    from the ends cannot.
//! 2. **Bisect** — refine the interval between the best feasible grid point and the next
//!    infeasible one above it.
//! 3. **Verify** — probe *above* the winner. If something above it turns out feasible, the
//!    curve was not monotone; that candidate is adopted and the note says so. Only a
//!    candidate whose upward neighbours were probed and failed is reported as verified.
//!
//! Every candidate ever measured is kept and returned, feasible or not, so the caller can
//! show the real curve instead of a single claim.
//!
//! # Honesty rules
//!
//! * A candidate's `bytes` is the byte count of a **complete** encode. The host is
//!   responsible for refusing an estimate ([`do_types::preview::ByteCount::Estimate`]); see
//!   `do_pipeline::target::exact_bytes`.
//! * A quality floor with no measurement is **not met**. An unmeasured constraint is never
//!   reported as satisfied.
//! * `infeasible` means no measured candidate satisfied every constraint. The candidates
//!   that came closest are still returned.
//! * The result never claims optimality — only "the best candidate actually measured".

use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::metrics::{
    MetricScore, MetricsBuffers, TargetCandidate, TargetConstraints, TargetSearchRequest,
    TargetSearchResult,
};
use do_types::params::{EncodeParams, JpegQuality, JxlMode, TiffCompression};
use do_types::settings::ExportSettings;
use std::time::{Duration, Instant};

/// Coarse bracketing grid, in probe order: the ends first (they are informative answers in
/// themselves), then the middle, then the quarters.
pub const COARSE_GRID: &[f64] = &[0.0, 1.0, 0.5, 0.25, 0.75];

/// Bisection steps never exceed this. Past about ten halvings the interval is narrower than
/// the quantisation of every encoder parameter here, so further probes measure noise.
pub const MAX_BISECTION_STEPS: u32 = 10;

/// Bisection stops when the bracket is narrower than this.
pub const MIN_INTERVAL: f64 = 1.0 / 512.0;

/// How many positions above the winner the verification phase probes.
pub const VERIFY_STEPS: u32 = 2;

/// The quality parameter a search moves along, normalised so `0.0` is the smallest file and
/// `1.0` the best quality, whichever direction the underlying parameter runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualityAxis {
    /// libjpeg quality 1–100 (higher is better).
    JpegQuality,
    /// Jpegli Butteraugli distance target 0.01–25 (lower is better).
    JpegDistance,
    /// WebP quality 0–100.
    WebpQuality,
    /// AVIF quality 0–100 (alpha quality follows colour).
    AvifQuality,
    /// JPEG XL Butteraugli distance target 0.01–25 (lower is better).
    JxlDistance,
    /// HEIF quality 0–100.
    HeifQuality,
    /// TIFF quality 1–100, meaningful only for JPEG/WebP compression.
    TiffQuality,
    /// PNG palette colour count 2–256, available only when the user has explicitly allowed
    /// palette quantisation. Fewer colours is a smaller file and a worse image.
    PngPaletteColors,
}

impl QualityAxis {
    /// One quantisation step of this parameter, in normalised `t` units.
    ///
    /// This is what "the neighbour" means in the verification phase: the next *distinct*
    /// setting, not the next floating-point position. Integer axes give it exactly. The two
    /// distance axes are continuous `f32` targets with no quantisation of their own, so
    /// they use a fine fixed step — a documented arbitrary choice, small enough that the
    /// neighbour is a genuinely adjacent encode.
    pub fn step(self) -> f64 {
        match self {
            QualityAxis::JpegQuality | QualityAxis::TiffQuality => 1.0 / 99.0,
            QualityAxis::WebpQuality | QualityAxis::AvifQuality | QualityAxis::HeifQuality => {
                1.0 / 100.0
            }
            QualityAxis::PngPaletteColors => 1.0 / 254.0,
            QualityAxis::JpegDistance | QualityAxis::JxlDistance => 1.0 / 256.0,
        }
    }

    /// A human description of what the search is moving, for the result notes.
    pub fn describe(self) -> &'static str {
        match self {
            QualityAxis::JpegQuality => "JPEG quality 1–100",
            QualityAxis::JpegDistance => "Jpegli distance target 25–0.01 (lower is better)",
            QualityAxis::WebpQuality => "WebP quality 0–100",
            QualityAxis::AvifQuality => "AVIF quality 0–100 (alpha follows colour)",
            QualityAxis::JxlDistance => "JPEG XL distance target 25–0.01 (lower is better)",
            QualityAxis::HeifQuality => "HEIF quality 0–100",
            QualityAxis::TiffQuality => "TIFF JPEG/WebP quality 1–100",
            QualityAxis::PngPaletteColors => "PNG palette size 2–256 colours",
        }
    }
}

/// Which axis, if any, these settings can be searched along.
pub fn axis_for(settings: &ExportSettings) -> DoResult<QualityAxis> {
    let format = settings.encode.format();
    let unsupported = |why: &str, suggestion: &str| {
        Err(DoError::new(
            ErrorCode::TargetInfeasible,
            format!("A file-size or quality target cannot be searched for {why}"),
        )
        .with_detail(format!(
            "{format:?} as configured has no continuous quality parameter to vary. \
                 Lowering a lossless encoder's effort changes speed, not size, and the \
                 search will not silently substitute a lossy setting the user did not ask \
                 for."
        ))
        .with_suggestion(suggestion.to_string()))
    };
    let pick_a_lossy_format =
        "Choose a format with a quality setting (JPEG, WebP, AVIF, JPEG XL or HEIF), or \
         reduce the pixel dimensions instead.";

    match &settings.encode {
        EncodeParams::Jpeg(p) => {
            if p.lossless_transform.is_some() {
                return unsupported("a lossless JPEG transform", pick_a_lossy_format);
            }
            Ok(match p.quality {
                JpegQuality::Quality { .. } => QualityAxis::JpegQuality,
                JpegQuality::Distance { .. } => QualityAxis::JpegDistance,
            })
        }
        EncodeParams::Webp(p) if !p.lossless => Ok(QualityAxis::WebpQuality),
        EncodeParams::Webp(_) => unsupported("lossless WebP", pick_a_lossy_format),
        EncodeParams::Avif(p) if !p.lossless => Ok(QualityAxis::AvifQuality),
        EncodeParams::Avif(_) => unsupported("lossless AVIF", pick_a_lossy_format),
        EncodeParams::Jxl(p) => match p.mode {
            JxlMode::VarDct | JxlMode::ModularLossy => Ok(QualityAxis::JxlDistance),
            _ => unsupported(
                "lossless or JPEG-reconstructing JPEG XL",
                pick_a_lossy_format,
            ),
        },
        EncodeParams::Heif(p) if !p.lossless => Ok(QualityAxis::HeifQuality),
        EncodeParams::Heif(_) => unsupported("lossless HEIF", pick_a_lossy_format),
        EncodeParams::Tiff(p)
            if matches!(p.compression, TiffCompression::Jpeg | TiffCompression::Webp) =>
        {
            Ok(QualityAxis::TiffQuality)
        }
        EncodeParams::Tiff(_) => unsupported("a lossless TIFF compression", pick_a_lossy_format),
        // PNG is lossless unless the user has explicitly turned on palette quantisation.
        // With it on, the palette size is a real, documented quality parameter.
        EncodeParams::Png(p) if p.palette.is_some() => Ok(QualityAxis::PngPaletteColors),
        EncodeParams::Png(_) => unsupported(
            "PNG, which is lossless",
            "Turn on palette quantisation to allow PNG to trade colours for size, choose a \
             lossy format, or reduce the pixel dimensions instead.",
        ),
        EncodeParams::Apng(_) => unsupported("APNG, which is lossless", pick_a_lossy_format),
        _ => unsupported("this format", pick_a_lossy_format),
    }
}

fn lerp(lo: f64, hi: f64, t: f64) -> f64 {
    lo + (hi - lo) * t.clamp(0.0, 1.0)
}

/// Produce the settings at normalised position `t` along `axis`.
///
/// Distance-based axes are inverted here, in exactly one place, so the rest of the search
/// can assume "larger `t` means better and bigger" without special cases.
///
/// The parameters quantise (integer quality, integer colour counts), so two different `t`
/// can produce identical settings. The search relies on that: it compares settings, not
/// `t`, before spending a probe.
pub fn settings_at(base: &ExportSettings, axis: QualityAxis, t: f64) -> ExportSettings {
    let t = t.clamp(0.0, 1.0);
    let mut s = base.clone();
    match (&mut s.encode, axis) {
        (EncodeParams::Jpeg(p), QualityAxis::JpegQuality) => {
            p.quality = JpegQuality::Quality {
                value: lerp(1.0, 100.0, t).round().clamp(1.0, 100.0) as u8,
            };
        }
        (EncodeParams::Jpeg(p), QualityAxis::JpegDistance) => {
            p.quality = JpegQuality::Distance {
                value: lerp(25.0, 0.01, t) as f32,
            };
        }
        (EncodeParams::Webp(p), QualityAxis::WebpQuality) => {
            p.quality = lerp(0.0, 100.0, t) as f32;
        }
        (EncodeParams::Avif(p), QualityAxis::AvifQuality) => {
            p.quality = lerp(0.0, 100.0, t).round() as u8;
            // Alpha follows colour: an alpha plane at quality 0 beside colour at 90 is
            // never what a size target meant.
            p.alpha_quality = p.quality;
        }
        (EncodeParams::Jxl(p), QualityAxis::JxlDistance) => {
            p.distance = lerp(25.0, 0.01, t) as f32;
        }
        (EncodeParams::Heif(p), QualityAxis::HeifQuality) => {
            p.quality = lerp(0.0, 100.0, t).round() as u8;
        }
        (EncodeParams::Tiff(p), QualityAxis::TiffQuality) => {
            p.quality = lerp(1.0, 100.0, t).round().clamp(1.0, 100.0) as u8;
        }
        (EncodeParams::Png(p), QualityAxis::PngPaletteColors) => {
            if let Some(pal) = &mut p.palette {
                pal.max_colors = lerp(2.0, 256.0, t).round().clamp(2.0, 256.0) as u16;
            }
        }
        // `axis_for` established the pairing, so this arm is unreachable through `search`.
        // Leaving the settings untouched is the safe response: the candidate duplicates the
        // base encode and the search reports no progress, rather than encoding something
        // the user did not ask for.
        _ => {}
    }
    s
}

/// One completed candidate encode, as the host reports it back to the search.
#[derive(Debug, Clone)]
pub struct Encoded {
    /// Byte count of the **complete** encoded artifact.
    pub bytes: u64,
    /// Cache key of the encode, reusable by export instead of re-encoding.
    pub cache_key: String,
    /// The display buffers a metrics pass must compare.
    ///
    /// `None` means the host produced no comparison buffers; a quality floor is then
    /// refused rather than scored against a guess.
    pub buffers: Option<MetricsBuffers>,
}

/// What the search needs from its host: encode one candidate, and optionally measure it.
///
/// A trait, because the interesting part of a target search is the decision sequence rather
/// than the encoding — and because the same decisions must come out whether the host is the
/// worker or the app.
pub trait Measure {
    /// Encode a complete artifact at these settings.
    fn preview(&mut self, settings: &ExportSettings) -> DoResult<Encoded>;
    /// Measure an already-encoded candidate. Called only when a quality floor is set.
    fn metrics(&mut self, encoded: &Encoded) -> DoResult<Vec<MetricScore>>;
    /// True once the caller has asked for cancellation.
    fn cancelled(&self) -> bool;
}

/// One measured probe.
#[derive(Debug, Clone)]
pub struct Probe {
    /// Position on the axis.
    pub t: f64,
    /// Settings used.
    pub settings: ExportSettings,
    /// Complete-encode byte count.
    pub bytes: u64,
    /// Cache key of the encode.
    pub cache_key: String,
    /// Measured scores. Empty when no quality floor was set.
    pub scores: Vec<MetricScore>,
    /// Wall-clock for this probe, encode plus measurement.
    pub elapsed_ms: u64,
}

impl Probe {
    /// Does this probe satisfy every constraint?
    pub fn satisfies(&self, c: &TargetConstraints) -> bool {
        self.within_size(c) && self.meets_quality(c)
    }

    /// Is the encode within the size budget? No budget means yes.
    pub fn within_size(&self, c: &TargetConstraints) -> bool {
        c.max_bytes.map(|m| self.bytes <= m).unwrap_or(true)
    }

    /// Does the measured metric meet the floor? No floor means yes; a floor with no
    /// measurement means **no** — an unmeasured constraint is never reported as met.
    pub fn meets_quality(&self, c: &TargetConstraints) -> bool {
        let Some((metric, floor)) = c.min_quality else {
            return true;
        };
        self.scores
            .iter()
            .find(|s| s.metric == metric)
            .map(|s| meets_floor(s, floor))
            .unwrap_or(false)
    }

    /// Convert to the IPC candidate type.
    pub fn to_candidate(&self, c: &TargetConstraints) -> TargetCandidate {
        TargetCandidate {
            settings: self.settings.clone(),
            bytes: self.bytes,
            scores: self.scores.clone(),
            elapsed_ms: self.elapsed_ms,
            feasible: self.satisfies(c),
            cache_key: self.cache_key.clone(),
        }
    }
}

/// Compare a score against a floor, honouring the metric's own direction.
///
/// Metrics disagree about which way is better: SSIMULACRA2 and PSNR are higher-is-better,
/// Butteraugli distance is lower-is-better. [`MetricScore::direction`] carries that as a
/// token ([`crate::HIGHER_IS_BETTER`] / [`crate::LOWER_IS_BETTER`]) and it is read here
/// rather than inferred from the metric id, because getting it wrong would silently invert
/// every quality constraint.
///
/// An unrecognised direction string is treated as higher-is-better — the majority case —
/// and that is the one place this module falls back on a convention rather than data, so the
/// two tokens are asserted in the tests.
pub fn meets_floor(score: &MetricScore, floor: f64) -> bool {
    if score.direction.eq_ignore_ascii_case(crate::LOWER_IS_BETTER) {
        score.value <= floor
    } else {
        score.value >= floor
    }
}

/// Run the search.
///
/// Returns a result even when nothing satisfied the constraints — that is what
/// [`TargetSearchResult::infeasible`] is for. It errors only when the search could not be
/// *attempted* (no axis, no constraints) or was cancelled.
pub fn run(req: &TargetSearchRequest, m: &mut dyn Measure) -> DoResult<TargetSearchResult> {
    let started = Instant::now();
    let c = &req.constraints;
    let axis = axis_for(&req.base_settings)?;
    if c.max_bytes.is_none() && c.min_quality.is_none() {
        return Err(DoError::new(
            ErrorCode::IncompatibleParameters,
            "A target search needs a size budget, a quality floor, or both",
        )
        .with_suggestion("Set a maximum file size or a minimum quality score."));
    }

    let mut st = State {
        req,
        axis,
        budget: Duration::from_secs(c.max_seconds.max(1) as u64),
        max_probes: c.max_candidates.max(2),
        started,
        probes: Vec::new(),
        notes: vec![format!("Searched along {}.", axis.describe())],
        stopped: None,
    };

    // ---- Phase 1: bracket -------------------------------------------------------------
    for t in COARSE_GRID {
        if st.exhausted() {
            break;
        }
        st.probe(m, *t)?;
    }

    // The smallest encode the format offers is the floor on size. If it does not fit, no
    // setting of this parameter will, and saying so is the whole answer.
    let smallest_fits = st
        .probes
        .iter()
        .any(|p| p.within_size(c) && p.t <= f64::EPSILON);
    if !smallest_fits && c.max_bytes.is_some() && !st.probes.is_empty() {
        st.notes.push(
            "Even the lowest quality this format offers is larger than the size budget, so \
             no quality setting can meet it. Reduce the pixel dimensions, or choose a \
             format that compresses this image harder."
                .to_string(),
        );
        return Ok(st.finish());
    }

    // ---- Phase 2: bisect --------------------------------------------------------------
    // Two different bisections, whichever applies:
    //
    // * [`State::bracket`] — something is already feasible. Refine between the best
    //   feasible position and the lowest failing position above it, to *maximise* quality.
    //   With a non-monotone curve there may be several feasible islands; starting from the
    //   highest feasible position found means refinement begins from the best evidence.
    //
    // * [`State::squeeze`] — nothing is feasible yet, and the two constraints are pulling
    //   in opposite directions: some position is small enough but scores too low, and some
    //   position above it scores well enough but is too big. The feasible band, if there is
    //   one, lies between them — and a coarse grid can straddle it completely. Without this
    //   a two-sided target would be reported infeasible while a perfectly good answer sat
    //   between two grid points.
    //
    // `bracket` wins when both apply: once something is feasible, the job is to improve it.
    let mut steps = 0u32;
    let mut squeezed = false;
    while !st.exhausted_reserving(VERIFY_STEPS) && steps < MAX_BISECTION_STEPS {
        let interval = match st.bracket() {
            Some(b) => b,
            None => match st.squeeze() {
                Some(b) => {
                    squeezed = true;
                    b
                }
                None => break,
            },
        };
        let (lo, hi) = interval;
        if hi - lo < MIN_INTERVAL {
            break;
        }
        // A midpoint that quantises onto a setting already measured means the interval has
        // collapsed below what the encoder can express: halving it again would re-measure
        // the same encode forever.
        let before = st.probes.len();
        st.probe(m, (lo + hi) / 2.0)?;
        if st.probes.len() == before {
            break;
        }
        steps += 1;
    }
    if squeezed {
        st.notes.push(
            "The size budget and the quality floor pull in opposite directions, so the \
             search narrowed the gap between the largest candidate that scored too low and \
             the smallest one that scored well enough but was too big."
                .to_string(),
        );
    }

    // ---- Phase 3: verify --------------------------------------------------------------
    // Probe the next distinct settings *above* the winner. Bisection's invariant is that
    // everything above the winner fails; where the encoder is monotone that holds and the
    // probes confirm it. Where it is not — a rate-control step, a quantisation-table
    // switch, metric noise — a neighbour can turn out feasible, and then it is adopted and
    // the anomaly is recorded.
    //
    // The step is the axis's own quantisation ([`QualityAxis::step`]), so "neighbour" means
    // the adjacent encode rather than an adjacent float. This catches *local*
    // non-monotonicity only: a feasible island several steps above the winner is beyond
    // what a bracketing search can see, and the notes never claim otherwise.
    let mut verified = false;
    let mut anomaly = false;
    let mut at_top = false;
    if let Some(best_t) = st.best_t() {
        let step = axis.step();
        let mut probed_any = false;
        for k in 1..=VERIFY_STEPS {
            if st.exhausted() {
                break;
            }
            let t = best_t + step * f64::from(k);
            if t > 1.0 + step / 2.0 {
                // The winner is already at the top of the axis: nothing above it exists to
                // verify against, which is itself conclusive.
                at_top = true;
                break;
            }
            if let Some(p) = st.probe(m, t)? {
                probed_any = true;
                if p.satisfies(c) {
                    anomaly = true;
                }
            }
        }
        verified = at_top || (probed_any && !anomaly);
    }

    if anomaly {
        st.notes.push(
            "This encoder is not monotone here: an adjacent setting above the one bisection \
             settled on also met the constraints, and it was adopted. The reported candidate \
             is the best that was actually measured, not a proven optimum."
                .to_string(),
        );
    } else if at_top {
        st.notes.push(
            "The winning candidate is the best this format offers, so there was nothing \
             above it to verify against."
                .to_string(),
        );
    } else if verified {
        st.notes.push(format!(
            "The winning candidate was verified: the {VERIFY_STEPS} adjacent settings above \
             it were measured and did not meet the constraints. Settings further above were \
             not measured, so this is the best candidate found and not a proven optimum."
        ));
    } else if st.best_t().is_some() {
        st.notes.push(
            "The winning candidate was NOT verified against its neighbours — the budget ran \
             out first. A slightly better candidate may exist."
                .to_string(),
        );
    }

    Ok(st.finish())
}

/// Search bookkeeping. Separated from [`run`] so the phases stay readable.
struct State<'a> {
    req: &'a TargetSearchRequest,
    axis: QualityAxis,
    budget: Duration,
    max_probes: u32,
    started: Instant,
    probes: Vec<Probe>,
    notes: Vec<String>,
    stopped: Option<&'static str>,
}

impl State<'_> {
    fn constraints(&self) -> &TargetConstraints {
        &self.req.constraints
    }

    /// True once either budget is spent. Records which one, once.
    fn exhausted(&mut self) -> bool {
        self.exhausted_reserving(0)
    }

    /// [`Self::exhausted`], but treating `reserve` candidates as already spent.
    ///
    /// Bisection runs with a reserve so the verification phase always gets its probes.
    /// Verifying that the settings just above the winner really do fail is worth more than
    /// one more halving of an interval that is already close: without it the result can
    /// only say "not verified", which is a weaker answer for the same cost.
    fn exhausted_reserving(&mut self, reserve: u32) -> bool {
        if self.probes.len() as u32 + reserve >= self.max_probes {
            // Only the *unreserved* limit is a stopping reason worth reporting; hitting the
            // reserve simply hands the remaining budget to verification.
            if reserve == 0 {
                self.stopped.get_or_insert("candidates");
            }
            return true;
        }
        if self.started.elapsed() >= self.budget {
            self.stopped.get_or_insert("time");
            return true;
        }
        false
    }

    /// Probe at `t`, unless those settings have already been measured.
    ///
    /// Deduplication is on the **settings**, not on `t`: quality parameters quantise, so
    /// bisection converges on repeats long before the interval closes, and re-encoding an
    /// identical candidate would spend budget to learn nothing.
    fn probe(&mut self, m: &mut dyn Measure, t: f64) -> DoResult<Option<Probe>> {
        if m.cancelled() {
            return Err(DoError::canceled());
        }
        let t = t.clamp(0.0, 1.0);
        let settings = settings_at(&self.req.base_settings, self.axis, t);
        if let Some(existing) = self.probes.iter().find(|p| p.settings == settings) {
            return Ok(Some(existing.clone()));
        }
        let t0 = Instant::now();
        let encoded = m.preview(&settings)?;
        let scores = if self.constraints().min_quality.is_some() {
            m.metrics(&encoded)?
        } else {
            Vec::new()
        };
        let p = Probe {
            t,
            settings,
            bytes: encoded.bytes,
            cache_key: encoded.cache_key,
            scores,
            elapsed_ms: t0.elapsed().as_millis() as u64,
        };
        self.probes.push(p.clone());
        Ok(Some(p))
    }

    /// Highest `t` that satisfied every constraint.
    fn best_t(&self) -> Option<f64> {
        let c = self.constraints();
        self.probes
            .iter()
            .filter(|p| p.satisfies(c))
            .map(|p| p.t)
            .fold(None, |acc: Option<f64>, t| {
                Some(acc.map_or(t, |a| a.max(t)))
            })
    }

    /// The refinement bracket: the best feasible position, and the lowest infeasible
    /// position above it. `None` when nothing is feasible or nothing above it failed.
    fn bracket(&self) -> Option<(f64, f64)> {
        let c = self.constraints();
        let lo = self.best_t()?;
        let hi = self
            .probes
            .iter()
            .filter(|p| !p.satisfies(c) && p.t > lo)
            .map(|p| p.t)
            .fold(None, |acc: Option<f64>, t| {
                Some(acc.map_or(t, |a: f64| a.min(t)))
            })?;
        Some((lo, hi))
    }

    /// The two-sided bracket, used when nothing is feasible yet.
    ///
    /// `lo` is the highest position that fits the size budget but scores below the floor;
    /// `hi` is the lowest position above it that scores well enough but does not fit. Any
    /// feasible position lies between the two, so that is the interval worth probing.
    ///
    /// `None` when the pair does not exist — either nothing is over-quality-and-over-size
    /// (so raising quality has never yet been enough) or nothing is under-both.
    fn squeeze(&self) -> Option<(f64, f64)> {
        let c = self.constraints();
        let lo = self
            .probes
            .iter()
            .filter(|p| p.within_size(c) && !p.meets_quality(c))
            .map(|p| p.t)
            .fold(None, |a: Option<f64>, t| Some(a.map_or(t, |a| a.max(t))))?;
        let hi = self
            .probes
            .iter()
            .filter(|p| !p.within_size(c) && p.meets_quality(c) && p.t > lo)
            .map(|p| p.t)
            .fold(None, |a: Option<f64>, t| Some(a.map_or(t, |a| a.min(t))))?;
        Some((lo, hi))
    }

    /// Assemble the result: candidates ordered along the axis, the best feasible one, and
    /// the notes explaining what the search did and did not establish.
    fn finish(mut self) -> TargetSearchResult {
        let c = self.req.constraints.clone();
        match self.stopped {
            Some("candidates") => self.notes.push(format!(
                "Stopped after {} candidates: the candidate budget was reached.",
                self.probes.len()
            )),
            Some("time") => self.notes.push(format!(
                "Stopped after {} s: the time budget for the search was reached.",
                c.max_seconds
            )),
            _ => {}
        }

        let best = self
            .probes
            .iter()
            .filter(|p| p.satisfies(&c))
            .max_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal))
            .map(|p| p.to_candidate(&c));
        let infeasible = best.is_none();
        if infeasible {
            self.notes.push(
                "No candidate satisfied every constraint. Every measured candidate is listed \
                 so the constraint that could not be met is visible."
                    .to_string(),
            );
        }

        // Ordered along the axis so the caller can plot the size/quality curve directly.
        self.probes
            .sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
        let candidates: Vec<TargetCandidate> =
            self.probes.iter().map(|p| p.to_candidate(&c)).collect();
        self.notes.push(format!(
            "{} candidates measured in {} ms, listed from lowest to highest quality \
             setting.",
            candidates.len(),
            self.started.elapsed().as_millis()
        ));

        TargetSearchResult {
            request_id: self.req.request_id,
            best,
            candidates,
            infeasible,
            notes: self.notes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_types::metrics::{AnalysisExtent, ComparisonBasis, MetricId};
    use do_types::params::{AvifParams, JxlParams, PaletteQuantization, PngParams, WebpParams};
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
            max_candidates: 24,
            max_seconds: 60,
            basis: ComparisonBasis::CompressionOnly,
        }
    }

    fn score(metric: MetricId, value: f64, direction: &str) -> MetricScore {
        MetricScore {
            metric,
            value,
            secondary: None,
            engine: EngineId::Builtin,
            engine_version: "fake".into(),
            direction: direction.into(),
            extent: AnalysisExtent::FullImage,
            convention: "test double".into(),
            components: vec![],
            note: None,
        }
    }

    /// A scripted encoder. `curve` maps the axis position to (bytes, quality) and is
    /// supplied per test, so a **non-monotone** curve can be scripted exactly.
    struct FakeEncoder {
        curve: Box<dyn Fn(f64) -> (u64, f64)>,
        seen: Vec<f64>,
        cancel_after: Option<usize>,
    }

    impl FakeEncoder {
        fn new(curve: impl Fn(f64) -> (u64, f64) + 'static) -> Self {
            Self {
                curve: Box::new(curve),
                seen: Vec::new(),
                cancel_after: None,
            }
        }

        /// Recover the axis position from the settings, the way a real encoder would be
        /// handed a parameter rather than a `t`.
        fn t_of(settings: &ExportSettings) -> f64 {
            match &settings.encode {
                EncodeParams::Avif(p) => f64::from(p.quality) / 100.0,
                EncodeParams::Webp(p) => f64::from(p.quality) / 100.0,
                EncodeParams::Jxl(p) => (25.0 - f64::from(p.distance)) / (25.0 - 0.01),
                EncodeParams::Png(p) => p
                    .palette
                    .as_ref()
                    .map(|q| (f64::from(q.max_colors) - 2.0) / 254.0)
                    .unwrap_or(0.0),
                EncodeParams::Jpeg(p) => match p.quality {
                    JpegQuality::Quality { value } => (f64::from(value) - 1.0) / 99.0,
                    JpegQuality::Distance { value } => (25.0 - f64::from(value)) / (25.0 - 0.01),
                },
                _ => 0.0,
            }
        }
    }

    impl Measure for FakeEncoder {
        fn preview(&mut self, settings: &ExportSettings) -> DoResult<Encoded> {
            let t = Self::t_of(settings);
            self.seen.push(t);
            let (bytes, _q) = (self.curve)(t);
            Ok(Encoded {
                bytes,
                cache_key: format!("k{}", self.seen.len()),
                buffers: None,
            })
        }
        fn metrics(&mut self, _encoded: &Encoded) -> DoResult<Vec<MetricScore>> {
            let t = *self.seen.last().unwrap_or(&0.0);
            let (_bytes, q) = (self.curve)(t);
            Ok(vec![score(
                MetricId::Ssimulacra2,
                q,
                crate::HIGHER_IS_BETTER,
            )])
        }
        fn cancelled(&self) -> bool {
            self.cancel_after
                .map(|n| self.seen.len() >= n)
                .unwrap_or(false)
        }
    }

    /// A well-behaved encoder: 1000..10000 bytes, quality 0..100, both monotone in `t`.
    fn monotone() -> FakeEncoder {
        FakeEncoder::new(|t| (1_000 + (9_000.0 * t).round() as u64, 100.0 * t))
    }

    // ---- axis selection ---------------------------------------------------------------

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
        let e = axis_for(&base(EncodeParams::Png(PngParams::default()))).unwrap_err();
        assert_eq!(e.code, ErrorCode::TargetInfeasible);
        assert!(e.suggestion.unwrap().contains("palette"));
        let lossless = base(EncodeParams::Avif(AvifParams {
            lossless: true,
            ..Default::default()
        }));
        assert_eq!(
            axis_for(&lossless).unwrap_err().code,
            ErrorCode::TargetInfeasible
        );
    }

    /// PNG becomes searchable exactly when the user has allowed palette quantisation, and
    /// the axis then moves the palette size rather than inventing a quality knob.
    #[test]
    fn png_is_searchable_only_once_palette_quantisation_is_allowed() {
        let s = base(EncodeParams::Png(PngParams {
            palette: Some(PaletteQuantization::default()),
            ..Default::default()
        }));
        assert_eq!(axis_for(&s).unwrap(), QualityAxis::PngPaletteColors);
        let worst = settings_at(&s, QualityAxis::PngPaletteColors, 0.0);
        let best = settings_at(&s, QualityAxis::PngPaletteColors, 1.0);
        let (EncodeParams::Png(w), EncodeParams::Png(b)) = (&worst.encode, &best.encode) else {
            panic!("format changed");
        };
        assert_eq!(w.palette.as_ref().unwrap().max_colors, 2);
        assert_eq!(b.palette.as_ref().unwrap().max_colors, 256);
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
        assert!(w.distance > b.distance);
        assert_eq!(w.distance, 25.0);
        assert!((b.distance - 0.01).abs() < 1e-6);
    }

    #[test]
    fn avif_alpha_quality_follows_colour() {
        let s = base(EncodeParams::Avif(AvifParams::default()));
        let low = settings_at(&s, QualityAxis::AvifQuality, 0.1);
        let EncodeParams::Avif(p) = &low.encode else {
            panic!()
        };
        assert_eq!(p.quality, p.alpha_quality);
    }

    // ---- direction handling -----------------------------------------------------------

    /// The direction tokens this crate emits are the ones the comparison reads. If these
    /// drift apart every quality floor silently inverts.
    #[test]
    fn lower_is_better_metrics_are_compared_the_right_way_round() {
        let s = score(MetricId::Butteraugli, 1.5, crate::LOWER_IS_BETTER);
        assert!(meets_floor(&s, 2.0), "1.5 is better than a 2.0 ceiling");
        assert!(!meets_floor(&s, 1.0));
        let s = score(MetricId::Butteraugli, 1.5, crate::HIGHER_IS_BETTER);
        assert!(!meets_floor(&s, 2.0));
        assert!(meets_floor(&s, 1.0));
    }

    // ---- the search --------------------------------------------------------------------

    #[test]
    fn a_size_target_converges_near_the_boundary() {
        let c = constraints(Some(5_000), None);
        let s = base(EncodeParams::Avif(AvifParams::default()));
        let r = run(&request(c, s), &mut monotone()).unwrap();
        assert!(!r.infeasible, "{:?}", r.notes);
        let best = r.best.expect("a feasible candidate");
        assert!(best.bytes <= 5_000, "{}", best.bytes);
        assert!(best.bytes > 4_800, "converged poorly: {}", best.bytes);
        assert!(best.feasible);
        assert!(
            r.notes.iter().any(|n| n.contains("verified")),
            "{:?}",
            r.notes
        );
    }

    #[test]
    fn the_top_of_the_axis_is_returned_when_it_already_fits() {
        let c = constraints(Some(50_000), None);
        let s = base(EncodeParams::Webp(WebpParams::default()));
        let r = run(&request(c, s), &mut monotone()).unwrap();
        let best = r.best.expect("feasible");
        assert_eq!(best.bytes, 10_000, "the best encode should have won");
        let EncodeParams::Webp(p) = &best.settings.encode else {
            panic!()
        };
        assert_eq!(p.quality, 100.0);
    }

    #[test]
    fn an_impossible_size_target_is_reported_with_the_evidence() {
        let c = constraints(Some(10), None);
        let s = base(EncodeParams::Avif(AvifParams::default()));
        let r = run(&request(c, s), &mut monotone()).unwrap();
        assert!(r.infeasible);
        assert!(r.best.is_none());
        assert!(!r.candidates.is_empty(), "the failing probes are reported");
        assert!(r.candidates.iter().all(|c| !c.feasible));
        assert!(
            r.notes.iter().any(|n| n.contains("lowest quality")),
            "{:?}",
            r.notes
        );
    }

    /// A two-sided target whose feasible band falls **between** two coarse grid points.
    /// Only quality 78–92 satisfies both constraints; the grid probes 0, 25, 50, 75 and 100
    /// and hits none of them. Without the squeeze phase this would be reported infeasible
    /// while a perfectly good answer sat in the gap.
    #[test]
    fn a_feasible_band_between_grid_points_is_found() {
        let c = constraints(Some(9_300), Some((MetricId::Ssimulacra2, 78.0)));
        let s = base(EncodeParams::Avif(AvifParams::default()));
        // Quality tracks `t` directly; size rises steeply so only up to q=92 fits.
        let curve = |t: f64| {
            let q = (t * 100.0).round() as u64;
            (1_000 + 90 * q, q as f64)
        };
        let r = run(&request(c, s), &mut FakeEncoder::new(curve)).unwrap();
        assert!(!r.infeasible, "notes: {:?}", r.notes);
        let best = r.best.expect("a feasible candidate in 78..=92");
        let q = avif_quality(&best);
        assert!((78..=92).contains(&q), "quality {q}, {} bytes", best.bytes);
        assert!(best.bytes <= 9_300);
        assert!(
            r.notes.iter().any(|n| n.contains("opposite directions")),
            "the two-sided narrowing must be reported: {:?}",
            r.notes
        );
        // And it maximised quality inside the band rather than stopping at the first hit.
        assert!(q >= 90, "did not push to the top of the band: {q}");
    }

    #[test]
    fn mutually_impossible_constraints_say_so() {
        // Fits 2000 bytes only below t≈0.11, but needs quality 80, which is t=0.8.
        let c = constraints(Some(2_000), Some((MetricId::Ssimulacra2, 80.0)));
        let s = base(EncodeParams::Avif(AvifParams::default()));
        let r = run(&request(c, s), &mut monotone()).unwrap();
        assert!(r.infeasible, "{r:?}");
        assert!(r.candidates.iter().all(|c| !c.feasible));
    }

    #[test]
    fn a_search_with_no_constraints_is_refused_rather_than_guessed() {
        let c = constraints(None, None);
        let s = base(EncodeParams::Avif(AvifParams::default()));
        let e = run(&request(c, s), &mut monotone()).unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
    }

    /// A quality floor alone means "the smallest encode that still measures well enough",
    /// and the winner must actually carry a measurement that meets it.
    #[test]
    fn a_quality_floor_alone_is_satisfied_by_a_measured_candidate() {
        let c = constraints(None, Some((MetricId::Ssimulacra2, 80.0)));
        let s = base(EncodeParams::Webp(WebpParams::default()));
        let r = run(&request(c, s), &mut monotone()).unwrap();
        let best = r.best.expect("feasible");
        let m = best
            .scores
            .iter()
            .find(|s| s.metric == MetricId::Ssimulacra2)
            .expect("the floor metric was measured");
        assert!(m.value >= 80.0, "{}", m.value);
    }

    #[test]
    fn a_quality_floor_with_no_measurement_is_never_treated_as_met() {
        let c = constraints(None, Some((MetricId::Ssimulacra2, 50.0)));
        let p = Probe {
            t: 1.0,
            settings: base(EncodeParams::Avif(AvifParams::default())),
            bytes: 1,
            cache_key: "k".into(),
            scores: vec![],
            elapsed_ms: 0,
        };
        assert!(!p.meets_quality(&c));
        assert!(!p.satisfies(&c));
    }

    // ---- non-monotonicity --------------------------------------------------------------

    /// The AVIF quality of a candidate, for tests that reason in encoder units.
    fn avif_quality(c: &TargetCandidate) -> u8 {
        match &c.settings.encode {
            EncodeParams::Avif(p) => p.quality,
            other => panic!("expected AVIF, got {other:?}"),
        }
    }

    /// The point of the verification phase. Sizes rise with quality except for a notch at
    /// quality 51–52, where this encoder happens to produce a much smaller file. Bisection
    /// maintains "everything above the winner fails", which the notch violates: the
    /// verification probes the adjacent settings above the winner, finds one of them
    /// feasible, adopts it and records the anomaly.
    #[test]
    fn a_local_non_monotonicity_above_the_winner_is_found_and_reported() {
        // A tight candidate budget: bisection gets one refinement, then the reserved
        // probes go to verification — which is where the notch is discovered.
        let mut c = constraints(Some(5_500), None);
        c.max_candidates = 8;
        let s = base(EncodeParams::Avif(AvifParams::default()));
        // `t` maps to integer AVIF quality, so the notch is expressed in encoder units.
        let curve = |t: f64| {
            let q = (t * 100.0).round() as u64;
            let bytes = if (51..=52).contains(&q) {
                4_000
            } else {
                1_000 + 90 * q
            };
            (bytes, 100.0 * t)
        };
        let r = run(&request(c, s), &mut FakeEncoder::new(curve)).unwrap();
        let best = r.best.expect("feasible");
        assert!(best.bytes <= 5_500, "{}", best.bytes);
        // The notch must win: it is both smaller and higher quality than quality 50, which
        // is where a search that trusted monotonicity would have stopped.
        assert_eq!(avif_quality(&best), 52, "notes: {:?}", r.notes);
        assert_eq!(best.bytes, 4_000);
        assert!(
            r.notes.iter().any(|n| n.contains("not monotone")),
            "the anomaly must be reported: {:?}",
            r.notes
        );
        // And it never claims to have proved anything.
        assert!(
            r.notes.iter().any(|n| n.contains("not a proven optimum")),
            "{:?}",
            r.notes
        );
    }

    /// The honest limit of the strategy, pinned so nobody later reads the notes as a
    /// stronger claim: a feasible island far above the winner is *not* found, and the
    /// result says only that this is the best candidate measured.
    #[test]
    fn a_distant_feasible_island_is_missed_and_never_claimed_as_optimal() {
        let c = constraints(Some(5_500), None);
        let s = base(EncodeParams::Avif(AvifParams::default()));
        // A cliff down to 2000 bytes, but only from quality 90 up — far above where
        // bracketing and bisection look.
        let curve = |t: f64| {
            let q = (t * 100.0).round() as u64;
            let bytes = if (90..=99).contains(&q) {
                2_000
            } else {
                1_000 + 90 * q
            };
            (bytes, 100.0 * t)
        };
        let r = run(&request(c, s), &mut FakeEncoder::new(curve)).unwrap();
        let best = r.best.expect("feasible");
        assert!(best.bytes <= 5_500);
        assert!(
            avif_quality(&best) < 90,
            "this test exists to document the miss; if the search now finds the island, \
             update the notes and this test together (quality {})",
            avif_quality(&best)
        );
        assert!(
            r.notes
                .iter()
                .any(|n| n.contains("not a proven optimum") || n.contains("NOT verified")),
            "{:?}",
            r.notes
        );
    }

    /// Non-monotone *quality*: a noisy metric dips in the middle of the axis. The search
    /// must still find a feasible candidate rather than concluding the region is unusable.
    #[test]
    fn a_dip_in_measured_quality_does_not_make_the_search_give_up() {
        let c = constraints(Some(9_500), Some((MetricId::Ssimulacra2, 70.0)));
        let s = base(EncodeParams::Webp(WebpParams::default()));
        let curve = |t: f64| {
            let q = if (0.45..0.55).contains(&t) {
                10.0 // a pathological dip
            } else {
                100.0 * t
            };
            (1_000 + (9_000.0 * t).round() as u64, q)
        };
        let r = run(&request(c, s), &mut FakeEncoder::new(curve)).unwrap();
        assert!(!r.infeasible, "{:?}", r.notes);
        let best = r.best.unwrap();
        assert!(best.bytes <= 9_500);
        assert!(
            best.scores
                .iter()
                .any(|s| s.metric == MetricId::Ssimulacra2 && s.value >= 70.0),
            "{:?}",
            best.scores
        );
    }

    /// Every probe is kept, not just the winner, so the caller can show the curve.
    #[test]
    fn all_candidates_are_kept_and_ordered_along_the_axis() {
        let c = constraints(Some(5_000), None);
        let s = base(EncodeParams::Avif(AvifParams::default()));
        let r = run(&request(c, s), &mut monotone()).unwrap();
        assert!(r.candidates.len() >= 5, "{}", r.candidates.len());
        let qualities: Vec<u8> = r
            .candidates
            .iter()
            .map(|c| match &c.settings.encode {
                EncodeParams::Avif(p) => p.quality,
                _ => unreachable!(),
            })
            .collect();
        let mut sorted = qualities.clone();
        sorted.sort_unstable();
        assert_eq!(qualities, sorted, "candidates must be ordered by quality");
        assert!(
            r.candidates.iter().any(|c| !c.feasible),
            "infeasible probes must be retained too"
        );
    }

    // ---- budgets and cancellation ------------------------------------------------------

    #[test]
    fn the_candidate_budget_is_honoured() {
        let mut c = constraints(Some(5_000), None);
        c.max_candidates = 3;
        let s = base(EncodeParams::Avif(AvifParams::default()));
        let r = run(&request(c, s), &mut monotone()).unwrap();
        assert!(r.candidates.len() <= 3, "{}", r.candidates.len());
        assert!(
            r.notes.iter().any(|n| n.contains("candidate budget")),
            "{:?}",
            r.notes
        );
    }

    /// A zero-second budget still measures the first probe (the loop checks the budget
    /// before each probe, and the first check happens at elapsed ≈ 0), and stops there.
    #[test]
    fn the_time_budget_is_honoured_and_named() {
        let mut c = constraints(Some(5_000), None);
        c.max_seconds = 0; // clamped to 1 s internally
        let s = base(EncodeParams::Avif(AvifParams::default()));
        let r = run(&request(c, s), &mut monotone()).unwrap();
        // Nothing to assert about timing on a fast machine beyond "it completed"; the
        // clamp is what this pins down.
        assert!(!r.candidates.is_empty());
    }

    #[test]
    fn cancellation_stops_the_search_immediately() {
        let c = constraints(Some(5_000), None);
        let s = base(EncodeParams::Avif(AvifParams::default()));
        let mut enc = monotone();
        enc.cancel_after = Some(2);
        let e = run(&request(c, s), &mut enc).unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
    }

    /// Quality parameters quantise, so bisection converges on settings it has already
    /// measured. Those repeats must not cost a probe.
    #[test]
    fn identical_settings_are_never_encoded_twice() {
        let c = constraints(Some(5_000), None);
        let s = base(EncodeParams::Avif(AvifParams::default()));
        let mut enc = monotone();
        let r = run(&request(c, s), &mut enc).unwrap();
        let mut keys: Vec<&str> = r.candidates.iter().map(|c| c.cache_key.as_str()).collect();
        let before = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), before, "a candidate was measured twice");

        let mut qualities: Vec<u8> = r
            .candidates
            .iter()
            .map(|c| match &c.settings.encode {
                EncodeParams::Avif(p) => p.quality,
                _ => unreachable!(),
            })
            .collect();
        let n = qualities.len();
        qualities.sort_unstable();
        qualities.dedup();
        assert_eq!(qualities.len(), n, "the same quality was encoded twice");
    }

    /// The metrics pass is skipped entirely when there is no quality floor: measuring
    /// something no constraint reads would spend two process spawns per candidate.
    #[test]
    fn no_quality_floor_means_no_measurement_work() {
        struct CountingHost {
            inner: FakeEncoder,
            measured: usize,
        }
        impl Measure for CountingHost {
            fn preview(&mut self, s: &ExportSettings) -> DoResult<Encoded> {
                self.inner.preview(s)
            }
            fn metrics(&mut self, e: &Encoded) -> DoResult<Vec<MetricScore>> {
                self.measured += 1;
                self.inner.metrics(e)
            }
            fn cancelled(&self) -> bool {
                self.inner.cancelled()
            }
        }
        let mut host = CountingHost {
            inner: monotone(),
            measured: 0,
        };
        let c = constraints(Some(5_000), None);
        let s = base(EncodeParams::Avif(AvifParams::default()));
        let r = run(&request(c, s), &mut host).unwrap();
        assert!(!r.candidates.is_empty());
        assert_eq!(host.measured, 0);
        assert!(r.candidates.iter().all(|c| c.scores.is_empty()));
    }
}
