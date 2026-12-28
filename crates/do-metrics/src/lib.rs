//! Quality metrics, difference maps and Optimize-to-Target.
//!
//! # What this crate measures, and against what
//!
//! Every number here compares **two pixel buffers that the preview already produced**. It
//! never opens a source file, never re-decodes an artifact and never guesses which scratch
//! file belongs to a cache key: the caller holds the [`do_types::preview::PreviewResult`]
//! and is the only party that knows which buffer is which, so it hands them over in
//! [`MetricsBuffers`].
//!
//! The three buffers come from `do_pipeline::preview`, all display-referred sRGB 8-bit via
//! `do_color::to_display_srgb8` (see `docs/dev/handoffs.md` § "B → F"):
//!
//! | buffer               | what it is                                          |
//! |----------------------|-----------------------------------------------------|
//! | `output_display`     | the encoded artifact, decoded again — what a viewer will see |
//! | `reference_display`  | the processed pre-encode reference                  |
//! | `original_display`   | the original mapped to the common geometry          |
//!
//! and the two comparison bases pick the reference:
//!
//! * [`ComparisonBasis::CompressionOnly`] — output vs `reference_display`. Isolates what
//!   the encoder did, with resizing, sharpening and colour conversion already applied to
//!   both sides.
//! * [`ComparisonBasis::TotalProcessingChange`] — output vs `original_display`. The whole
//!   difference between what the user started with and what they will get.
//!
//! Both are labelled in every [`MetricScore::convention`], because the same file scores
//! very differently under the two.
//!
//! # Exactness
//!
//! A canonical score requires an **exact** preview: `PreviewFidelity::Exact` encodes the
//! full image, muxes metadata, decodes *that artifact* and returns its buffers. An
//! approximate preview encodes a reduced or cropped image, so its buffers describe an
//! artifact the user will never receive. This crate cannot tell the two apart from the
//! buffers alone — the caller must only score exact previews, and
//! `do_pipeline::target::search` does.
//!
//! # Honesty rules enforced here
//!
//! * SSIMULACRA2 and Butteraugli come from the pinned libjxl reference tools, never from a
//!   reimplementation, and their version is probed rather than hard-coded ([`tools`]).
//! * An HDR source with no SDR mapping is **refused**, not scored: both tools are SDR
//!   metrics and feeding them PQ-referred samples produces a meaningless number.
//! * A difference map is never labelled as a metric it is not. The only per-pixel
//!   perceptual map in this build is Butteraugli's own; everything else is an absolute
//!   difference view with its amplification stated in the legend.
//! * A score's [`AnalysisExtent`] travels with it, so a crop score can never be read as a
//!   full-image score.

#![deny(missing_docs)]

pub mod diff;
pub mod image;
pub mod pngio;
pub mod proc;
pub mod psnr;
pub mod search;
pub mod tools;

use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::geometry::CropRect;
use do_types::metrics::{
    AnalysisExtent, ComparisonBasis, CompositeBackground, DifferenceMap, DifferenceMapKind,
    MetricComponent, MetricId, MetricScore, MetricsBuffers, MetricsRequest, MetricsResult,
    SdrPathStatus,
};
use do_types::preview::{PixelBufferDesc, SampleFormat};
use do_types::EngineId;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::image::{Rgb, Rgba};

/// Wall-clock limit for one reference-tool invocation.
///
/// SSIMULACRA2 on a 1024×768 image takes well under a second on the reference machine; five
/// minutes is a runaway guard, not a working budget. Exceeding it kills the tool and reports
/// [`ErrorCode::LimitExceeded`].
pub const TOOL_TIMEOUT: Duration = Duration::from_secs(300);

/// Edge length of the tiles [`AnalysisExtent::Sampled`] measures.
pub const SAMPLED_TILE_EDGE: u32 = 256;

/// Hard cap on sampled tiles, whatever the request asks for. Each tile costs two process
/// spawns per helper metric.
pub const MAX_SAMPLED_TILES: u32 = 16;

/// Default amplification for the absolute-difference views when the request names none.
///
/// 1.0 — raw. An amplified map is a deliberate choice by the user, never a default that
/// silently exaggerates a difference.
pub const DEFAULT_AMPLIFICATION: f64 = 1.0;

/// Direction token for metrics where a larger value is better. This exact string is read by
/// the target search to decide which way a quality floor points, so it is a token and not
/// prose.
pub const HIGHER_IS_BETTER: &str = "higher_is_better";
/// Direction token for metrics where a smaller value is better.
pub const LOWER_IS_BETTER: &str = "lower_is_better";

/// Compute metrics and difference maps for a preview that has already been produced.
///
/// The buffers are taken from [`MetricsRequest::buffers`], which is how the worker protocol
/// carries them. A request without buffers is unserviceable and returns
/// [`ErrorCode::ProtocolError`] naming the missing field rather than inventing an artifact.
///
/// This form cannot be cancelled. Callers that can cancel — the worker, the target search —
/// should use [`measure_with`] and pass their cancellation flag, so a long-running tool is
/// killed instead of being waited out.
pub fn measure(
    native_bin_dir: &Path,
    scratch_dir: &Path,
    req: &MetricsRequest,
) -> DoResult<MetricsResult> {
    let buffers = req.buffers.as_ref().ok_or_else(|| {
        DoError::new(
            ErrorCode::ProtocolError,
            "this metrics request carries no pixel buffers to compare",
        )
        .with_detail(
            "MetricsRequest::buffers is None. The scratch files behind a cache key carry no \
             geometry of their own, so the caller that holds the PreviewResult must supply \
             output_display, reference_display and original_display."
                .to_string(),
        )
        .with_suggestion("Re-run the preview and pass its buffers with the metrics request.")
    })?;
    measure_with(native_bin_dir, scratch_dir, req, buffers, &|| false)
}

/// [`measure`] with the buffers supplied explicitly and a cancellation flag.
///
/// `native_bin_dir` is the **`bin/` directory** of the native bundle (the same value as
/// `do_pipeline::Env::native_dir`), which is where `ssimulacra2` and `butteraugli_main`
/// live. `scratch_dir` is the root the buffer handles in `inputs` are relative to, and is
/// where the PNG pair and any difference-map buffers are written.
pub fn measure_with(
    native_bin_dir: &Path,
    scratch_dir: &Path,
    req: &MetricsRequest,
    inputs: &MetricsBuffers,
    cancel: &dyn Fn() -> bool,
) -> DoResult<MetricsResult> {
    let started = Instant::now();
    let mut notes: Vec<String> = Vec::new();

    if req.metrics.is_empty() && req.difference_maps.is_empty() {
        return Err(DoError::new(
            ErrorCode::IncompatibleParameters,
            "a metrics request asked for neither a score nor a difference map",
        )
        .with_suggestion("Name at least one metric or one difference map."));
    }

    // ---- 1. HDR gate ------------------------------------------------------------------
    match &inputs.sdr_path {
        SdrPathStatus::Sdr => {}
        SdrPathStatus::HdrMappedToSdr { policy } => notes.push(format!(
            "The source is high dynamic range. These scores describe the SDR rendering \
             produced by the '{policy}' tone-mapping policy — the image the user sees — and \
             not the HDR original. SSIMULACRA2 and Butteraugli are SDR metrics and have no \
             defined meaning on HDR-referred samples."
        )),
        SdrPathStatus::HdrUnmapped { reason } => {
            return Err(DoError::new(
                ErrorCode::UnsupportedVariant,
                "this high-dynamic-range image has no SDR rendering to measure",
            )
            .with_detail(format!(
                "SSIMULACRA2 and Butteraugli are SDR metrics; scoring HDR-referred samples \
                 would produce a number with no meaning. Reported reason: {reason}"
            ))
            .with_suggestion(
                "Choose an explicit HDR-to-SDR tone-mapping policy, then measure the SDR \
                 rendering.",
            ));
        }
    }

    // ---- 2. Load the pair the basis selects -------------------------------------------
    let (reference_desc, basis_label) = match req.basis {
        ComparisonBasis::CompressionOnly => (
            &inputs.reference_display,
            "decoded output vs the processed pre-encode reference (compression only)",
        ),
        ComparisonBasis::TotalProcessingChange => (
            &inputs.original_display,
            "decoded output vs the original at the common geometry (total processing change)",
        ),
    };
    let output = crate::image::load(scratch_dir, &inputs.output_display)?;
    let reference = crate::image::load(scratch_dir, reference_desc)?;
    if output.width != reference.width
        || output.height != reference.height
        || output.depth != reference.depth
    {
        return Err(DoError::new(
            ErrorCode::IncompatibleParameters,
            "the two buffers to compare are not the same size and precision",
        )
        .with_detail(format!(
            "output {}x{} at {} bits vs reference {}x{} at {} bits. The preview produces all \
             comparison buffers at the common geometry; a mismatch means the wrong buffers \
             were paired.",
            output.width,
            output.height,
            output.depth,
            reference.width,
            reference.height,
            reference.depth
        )));
    }
    notes.push(format!("Comparison basis: {basis_label}."));

    // ---- 3. Resolve the extent into the rectangles that will be measured --------------
    let plan = plan_extent(&req.extent, inputs, output.width, output.height)?;
    if let Some(n) = &plan.note {
        notes.push(n.clone());
    }

    // ---- 4. Crop, and composite alpha away -------------------------------------------
    let mut pairs: Vec<Tile> = Vec::with_capacity(plan.rects.len());
    let mut any_alpha = false;
    for rect in &plan.rects {
        let o = output.crop(*rect)?;
        let r = reference.crop(*rect)?;
        any_alpha |= !o.is_opaque() || !r.is_opaque();
        pairs.push(Tile {
            out_rgb: o.composite(req.background),
            ref_rgb: r.composite(req.background),
            out_rgba: o,
            ref_rgba: r,
        });
    }
    let bg_name = background_name(req.background);
    if any_alpha {
        notes.push(format!(
            "Transparent pixels were composited on {bg_name} before scoring, because both \
             reference tools measure opaque images. The score therefore depends on this \
             background; the alpha channel itself is reported separately by the alpha \
             difference view."
        ));
    } else {
        notes.push(format!(
            "Neither image has transparency, so the {bg_name} compositing background made no \
             difference to these scores."
        ));
    }

    // ---- 5. Measure -------------------------------------------------------------------
    let mut ctx = Ctx {
        native_bin_dir,
        cancel,
        work_dir: work_dir(scratch_dir, req.request_id),
        engine_version: tools::libjxl_version(native_bin_dir, cancel),
        composited_on: bg_name,
        basis_label,
        extent: req.extent.clone(),
        scope: plan.scope.clone(),
        depth: output.depth,
        sampled: plan.rects.len() > 1,
    };
    std::fs::create_dir_all(&ctx.work_dir).map_err(|e| {
        DoError::new(
            ErrorCode::Io,
            format!(
                "could not create the measurement working directory {}: {e}",
                ctx.work_dir.display()
            ),
        )
    })?;

    let need_butteraugli_map = req
        .difference_maps
        .contains(&DifferenceMapKind::Butteraugli)
        && !ctx.sampled;
    let need_pngs = req
        .metrics
        .iter()
        .any(|m| matches!(m, MetricId::Ssimulacra2 | MetricId::Butteraugli))
        || need_butteraugli_map;

    let mut written: Vec<PngPair> = Vec::new();
    if need_pngs {
        for (i, t) in pairs.iter().enumerate() {
            written.push(ctx.write_pair(i, t)?);
        }
    }

    let mut scores: Vec<MetricScore> = Vec::new();
    let mut butteraugli_run: Option<tools::Butteraugli> = None;

    for metric in dedup(&req.metrics) {
        if (ctx.cancel)() {
            return Err(DoError::canceled());
        }
        match metric {
            MetricId::Ssimulacra2 => scores.push(ctx.score_ssimulacra2(&written)?),
            MetricId::Butteraugli => {
                let (score, run) = ctx.score_butteraugli(&written, need_butteraugli_map)?;
                scores.push(score);
                butteraugli_run = run;
            }
            MetricId::Psnr => scores.push(ctx.score_psnr(&pairs)?),
        }
    }

    // A Butteraugli map can be asked for without the Butteraugli score. Run the tool for
    // the map alone rather than silently dropping the request.
    if need_butteraugli_map && butteraugli_run.is_none() {
        let (_score, run) = ctx.score_butteraugli(&written, true)?;
        butteraugli_run = run;
    }

    // ---- 6. Difference maps -----------------------------------------------------------
    let amplification = normalise_amplification(req.map_amplification);
    if req.map_amplification.is_some() && amplification == DEFAULT_AMPLIFICATION {
        notes.push(
            "The requested map amplification was not a positive finite number, so the \
             difference views are shown raw (amplification 1.0)."
                .to_string(),
        );
    }
    let mut maps: Vec<DifferenceMap> = Vec::new();
    if !req.difference_maps.is_empty() {
        if ctx.sampled {
            notes.push(
                "No difference map was produced: the analysed area is a set of disjoint \
                 sampled tiles, and a single image assembled from them would misrepresent \
                 where the differences are."
                    .to_string(),
            );
        } else {
            let t = &pairs[0];
            for kind in dedup(&req.difference_maps) {
                if (ctx.cancel)() {
                    return Err(DoError::canceled());
                }
                match ctx.build_map(
                    scratch_dir,
                    kind,
                    t,
                    amplification,
                    butteraugli_run.as_ref(),
                )? {
                    Some(m) => maps.push(m),
                    None => notes.push(format!(
                        "No {} difference map was produced because Butteraugli did not write \
                         one.",
                        map_name(kind)
                    )),
                }
            }
        }
    }

    Ok(MetricsResult {
        request_id: req.request_id,
        item_id: req.item_id.clone(),
        basis: req.basis,
        scores,
        maps,
        notes,
        elapsed_ms: started.elapsed().as_millis() as u64,
        scope: std::mem::take(&mut ctx.scope),
    })
}

// =======================================================================================
// Extent planning
// =======================================================================================

/// One rectangle of the analysed area, already cropped and composited.
struct Tile {
    out_rgb: Rgb,
    ref_rgb: Rgb,
    out_rgba: Rgba,
    ref_rgba: Rgba,
}

struct Plan {
    rects: Vec<CropRect>,
    scope: String,
    note: Option<String>,
}

/// Turn an [`AnalysisExtent`] into the rectangles to measure plus the human scope string.
///
/// A protection region is reduced to the **bounding box** of its rectangle: the reference
/// tools take a rectangular image, and a feathered or polygonal mask cannot be handed to
/// them without inventing pixels outside the mask. That is stated in the returned note and
/// in `docs/user/metrics.md` — the alternative (filling the outside with a flat colour)
/// would change the score by an unknown amount.
fn plan_extent(
    extent: &AnalysisExtent,
    inputs: &MetricsBuffers,
    width: u32,
    height: u32,
) -> DoResult<Plan> {
    let full = CropRect {
        x: 0,
        y: 0,
        width,
        height,
    };
    match extent {
        AnalysisExtent::FullImage => Ok(Plan {
            rects: vec![full],
            scope: format!("full image ({width}×{height})"),
            note: None,
        }),
        AnalysisExtent::Crop { rect } => Ok(Plan {
            rects: vec![*rect],
            scope: format!(
                "crop {},{} {}×{} of {width}×{height}",
                rect.x, rect.y, rect.width, rect.height
            ),
            note: Some(format!(
                "Scored over a {}×{} crop at {},{}, not the whole image.",
                rect.width, rect.height, rect.x, rect.y
            )),
        }),
        AnalysisExtent::Region { region_id } => {
            let rect = inputs.region_rect.ok_or_else(|| {
                DoError::new(
                    ErrorCode::ProtocolError,
                    format!("region '{region_id}' was not resolved to a rectangle"),
                )
                .with_detail(
                    "MetricsBuffers::region_rect is None. Region ids live in the project's \
                     protection masks, which this crate does not read; the caller must \
                     resolve the id to pixel coordinates."
                        .to_string(),
                )
            })?;
            Ok(Plan {
                rects: vec![rect],
                scope: format!(
                    "region '{region_id}' {},{} {}×{} of {width}×{height}",
                    rect.x, rect.y, rect.width, rect.height
                ),
                note: Some(format!(
                    "Scored over the bounding box of region '{region_id}' ({},{} {}×{}). Any \
                     feathering or non-rectangular shape of the region is ignored for \
                     scoring: the reference tools take a rectangular image.",
                    rect.x, rect.y, rect.width, rect.height
                )),
            })
        }
        AnalysisExtent::Sampled { tiles } => {
            let rects = sample_tiles(width, height, *tiles);
            let n = rects.len();
            if n == 0 {
                return Err(DoError::new(
                    ErrorCode::ParameterOutOfRange,
                    "a sampled measurement needs at least one tile",
                ));
            }
            let edge = rects[0].width.min(rects[0].height);
            Ok(Plan {
                rects,
                scope: format!("sampled: {n} tiles of {edge}×{edge} from {width}×{height}"),
                note: Some(format!(
                    "Sampled measurement: {n} tiles of {edge}×{edge} on an even grid, not the \
                     whole image. This is a survey, not a canonical full-image score."
                )),
            })
        }
    }
}

/// Lay out up to `want` tiles of [`SAMPLED_TILE_EDGE`] on an even grid.
///
/// The grid is as square as the tile count allows and the tiles are spread across the whole
/// image rather than clustered, so the survey is not dominated by one corner. A tile is
/// shrunk to the image when the image is smaller than one tile.
fn sample_tiles(width: u32, height: u32, want: u32) -> Vec<CropRect> {
    let want = want.clamp(1, MAX_SAMPLED_TILES);
    let edge = SAMPLED_TILE_EDGE.min(width).min(height);
    if edge == 0 {
        return Vec::new();
    }
    // Largest square grid that fits the requested count.
    let mut cols = (want as f64).sqrt().floor() as u32;
    cols = cols.max(1);
    let mut rows = want / cols;
    rows = rows.max(1);
    // Never ask for more tiles than can be placed without overlapping.
    cols = cols.min((width / edge).max(1));
    rows = rows.min((height / edge).max(1));
    let mut out = Vec::with_capacity((cols * rows) as usize);
    for r in 0..rows {
        for c in 0..cols {
            // Even spacing of the tile *centres* across the available span.
            let span_x = width - edge;
            let span_y = height - edge;
            let x = if cols == 1 {
                span_x / 2
            } else {
                (span_x as u64 * c as u64 / (cols - 1) as u64) as u32
            };
            let y = if rows == 1 {
                span_y / 2
            } else {
                (span_y as u64 * r as u64 / (rows - 1) as u64) as u32
            };
            out.push(CropRect {
                x,
                y,
                width: edge,
                height: edge,
            });
        }
    }
    out
}

// =======================================================================================
// Measurement context
// =======================================================================================

/// The PNG pair written for one tile, in the argument order the tools take.
struct PngPair {
    reference: PathBuf,
    distorted: PathBuf,
    index: usize,
}

struct Ctx<'a> {
    native_bin_dir: &'a Path,
    cancel: &'a dyn Fn() -> bool,
    work_dir: PathBuf,
    engine_version: String,
    composited_on: &'static str,
    basis_label: &'static str,
    extent: AnalysisExtent,
    scope: String,
    depth: u8,
    sampled: bool,
}

impl Ctx<'_> {
    /// The shared preprocessing convention every score in this result was produced under.
    fn convention(&self, tail: &str) -> String {
        format!(
            "{}; composited on {}; sRGB {}-bit PNG with an sRGB chunk (rendering intent \
             perceptual); {}; {tail}",
            self.basis_label, self.composited_on, self.depth, self.scope
        )
    }

    fn write_pair(&self, index: usize, t: &Tile) -> DoResult<PngPair> {
        let reference = self.work_dir.join(format!("reference-{index}.png"));
        let distorted = self.work_dir.join(format!("distorted-{index}.png"));
        crate::pngio::write_rgb(&reference, &t.ref_rgb)?;
        crate::pngio::write_rgb(&distorted, &t.out_rgb)?;
        Ok(PngPair {
            reference,
            distorted,
            index,
        })
    }

    fn score_ssimulacra2(&self, pairs: &[PngPair]) -> DoResult<MetricScore> {
        let mut values = Vec::with_capacity(pairs.len());
        for p in pairs {
            if (self.cancel)() {
                return Err(DoError::canceled());
            }
            values.push(
                tools::ssimulacra2(
                    self.native_bin_dir,
                    &p.reference,
                    &p.distorted,
                    TOOL_TIMEOUT,
                    self.cancel,
                )?
                .score,
            );
        }
        let (value, note) = if values.len() == 1 {
            let v = values[0];
            let note = (v >= tools::SSIMULACRA2_MAX).then(|| {
                "The tool reports its maximum, 100, which it defines as mathematically \
                 lossless: every composited sample matched."
                    .to_string()
            });
            (v, note)
        } else {
            (
                values.iter().sum::<f64>() / values.len() as f64,
                Some(format!(
                    "Arithmetic mean of {} separate tile scores. SSIMULACRA2 is not additive, \
                     so this is a survey figure and not the score the tool would give the \
                     whole image.",
                    values.len()
                )),
            )
        };
        Ok(MetricScore {
            metric: MetricId::Ssimulacra2,
            value,
            secondary: None,
            engine: EngineId::Ssimulacra2Tool,
            engine_version: self.engine_version.clone(),
            direction: HIGHER_IS_BETTER.to_string(),
            extent: self.extent.clone(),
            convention: self.convention(
                "libjxl reference `ssimulacra2` tool at its default settings; scale -inf..100, \
                 100 = mathematically lossless",
            ),
            components: Vec::new(),
            note,
        })
    }

    fn score_butteraugli(
        &self,
        pairs: &[PngPair],
        want_map: bool,
    ) -> DoResult<(MetricScore, Option<tools::Butteraugli>)> {
        let mut runs = Vec::with_capacity(pairs.len());
        for p in pairs {
            if (self.cancel)() {
                return Err(DoError::canceled());
            }
            let (raw, heat) = if want_map {
                (
                    Some(self.work_dir.join(format!("butteraugli-{}.pfm", p.index))),
                    Some(self.work_dir.join(format!("butteraugli-{}.png", p.index))),
                )
            } else {
                (None, None)
            };
            runs.push(tools::butteraugli(
                self.native_bin_dir,
                &p.reference,
                &p.distorted,
                raw.as_deref(),
                heat.as_deref(),
                TOOL_TIMEOUT,
                self.cancel,
            )?);
        }
        let convention = self.convention(&format!(
            "libjxl reference `butteraugli_main`, intensity target {} nits (SDR viewing \
             conditions), {}-norm reported as the secondary value; scale 0..inf, 0 = identical",
            tools::SDR_INTENSITY_TARGET_NITS,
            tools::BUTTERAUGLI_PNORM
        ));
        let (value, secondary, note) = if runs.len() == 1 {
            let r = &runs[0];
            let note = (r.max_distance == 0.0).then(|| {
                "Zero distance: Butteraugli found no difference anywhere in the composited \
                 image."
                    .to_string()
            });
            (r.max_distance, r.pnorm, note)
        } else {
            (
                runs.iter().map(|r| r.max_distance).fold(0.0, f64::max),
                None,
                Some(format!(
                    "Largest maximum distance over {} separate tiles. The {}-norm is not \
                     reported for a sampled measurement because norms over disjoint tiles do \
                     not combine.",
                    runs.len(),
                    tools::BUTTERAUGLI_PNORM
                )),
            )
        };
        let first = runs.into_iter().next();
        Ok((
            MetricScore {
                metric: MetricId::Butteraugli,
                value,
                secondary,
                engine: EngineId::ButteraugliTool,
                engine_version: self.engine_version.clone(),
                direction: LOWER_IS_BETTER.to_string(),
                extent: self.extent.clone(),
                convention,
                components: Vec::new(),
                note,
            },
            if want_map { first } else { None },
        ))
    }

    fn score_psnr(&self, tiles: &[Tile]) -> DoResult<MetricScore> {
        let refs: Vec<(&Rgb, &Rgb)> = tiles.iter().map(|t| (&t.ref_rgb, &t.out_rgb)).collect();
        let p = crate::psnr::psnr_many(&refs)?;
        let note = if p.identical {
            Some(format!(
                "Every sample matched, so the true PSNR is infinite. JSON has no infinity, so \
                 the finite stand-in {} dB is reported and flagged here.",
                crate::psnr::Psnr::CAP_DB
            ))
        } else if self.sampled {
            Some(format!(
                "Pooled over the samples of all {} tiles. Unlike the perceptual metrics this \
                 pooling is exact: PSNR is a mean of squared errors.",
                tiles.len()
            ))
        } else {
            None
        };
        Ok(MetricScore {
            metric: MetricId::Psnr,
            value: p.rgb,
            secondary: None,
            engine: EngineId::Builtin,
            engine_version: format!("built in ({})", env!("CARGO_PKG_VERSION")),
            direction: HIGHER_IS_BETTER.to_string(),
            extent: self.extent.clone(),
            convention: self.convention(&format!(
                "10·log10(peak²/MSE) with peak {} at {} bits, over the non-linear sRGB \
                 samples; the reported value pools R, G and B into one mean squared error, \
                 and Rec.709 luma is a component",
                if self.depth <= 8 { 255 } else { 65535 },
                self.depth
            )),
            components: vec![
                MetricComponent {
                    name: "rgb".into(),
                    value: p.rgb,
                },
                MetricComponent {
                    name: "R".into(),
                    value: p.r,
                },
                MetricComponent {
                    name: "G".into(),
                    value: p.g,
                },
                MetricComponent {
                    name: "B".into(),
                    value: p.b,
                },
                MetricComponent {
                    name: "luma".into(),
                    value: p.luma,
                },
            ],
            note,
        })
    }

    /// Build one difference map. `Ok(None)` means Butteraugli was asked for a map and did
    /// not produce one — reported as an absence, never substituted with a different map.
    fn build_map(
        &self,
        scratch_dir: &Path,
        kind: DifferenceMapKind,
        t: &Tile,
        amplification: f64,
        butteraugli: Option<&tools::Butteraugli>,
    ) -> DoResult<Option<DifferenceMap>> {
        if kind == DifferenceMapKind::Butteraugli {
            let Some(b) = butteraugli else {
                return Ok(None);
            };
            return self.butteraugli_map(scratch_dir, b);
        }
        let plane = match kind {
            DifferenceMapKind::AbsRgb => crate::diff::abs_rgb(&t.ref_rgb, &t.out_rgb)?,
            DifferenceMapKind::AbsLuma => crate::diff::abs_luma(&t.ref_rgb, &t.out_rgb)?,
            DifferenceMapKind::AbsChroma => crate::diff::abs_chroma(&t.ref_rgb, &t.out_rgb)?,
            DifferenceMapKind::Alpha => crate::diff::abs_alpha(&t.ref_rgba, &t.out_rgba)?,
            DifferenceMapKind::Butteraugli => unreachable!("handled above"),
        };
        let (buf, white_at) = crate::diff::render_gray_rgba8(&plane, amplification);
        let handle = self.publish(scratch_dir, map_name(kind), plane.width, plane.height, &buf)?;
        Ok(Some(DifferenceMap {
            kind,
            display: handle,
            legend_min: 0.0,
            legend_max: white_at,
            units: plane.units.clone(),
            amplification,
            colouring: format!(
                "Grayscale ramp computed in this application: black = no difference, white = \
                 {white_at:.6} in the units above{}. The largest difference actually present \
                 is {:.6}. This is an absolute-difference view, not a perceptual metric.",
                if amplification == 1.0 {
                    String::new()
                } else {
                    format!(" (raw values multiplied by {amplification} and clamped)")
                },
                plane.max_value
            ),
        }))
    }

    fn butteraugli_map(
        &self,
        scratch_dir: &Path,
        b: &tools::Butteraugli,
    ) -> DoResult<Option<DifferenceMap>> {
        // The legend range comes from the raw PFM, which holds Butteraugli's own distances
        // on their own scale. Without it there is no honest legend for the heat map.
        let (lo, hi) = match &b.distmap {
            Some(m) => m.range(),
            None => return Ok(None),
        };
        let units = format!(
            "Butteraugli distance at an intensity target of {} nits (0 = identical; ~1 is \
             the scale's just-noticeable step)",
            tools::SDR_INTENSITY_TARGET_NITS
        );
        // Prefer the tool's own false-colour rendering; fall back to a grayscale ramp over
        // the raw distances, and say which one the user is looking at.
        if let Some(png) = &b.distmap_png {
            if let Ok(bytes) = std::fs::read(png) {
                if let Ok((w, h, rgba)) = crate::pngio::read_rgba8(&bytes) {
                    let handle = self.publish(scratch_dir, "butteraugli", w, h, &rgba)?;
                    return Ok(Some(DifferenceMap {
                        kind: DifferenceMapKind::Butteraugli,
                        display: handle,
                        legend_min: lo,
                        legend_max: hi,
                        units,
                        amplification: 1.0,
                        colouring: "False-colour heat map written by `butteraugli_main \
                                    --distmap`, on the tool's own scale and unmodified. The \
                                    legend range is the minimum and maximum of the raw \
                                    distances from `--rawdistmap`."
                            .to_string(),
                    }));
                }
            }
        }
        let m = b.distmap.as_ref().expect("checked above");
        let buf = crate::diff::render_range_rgba8(&m.values, lo, hi);
        let handle = self.publish(scratch_dir, "butteraugli", m.width, m.height, &buf)?;
        Ok(Some(DifferenceMap {
            kind: DifferenceMapKind::Butteraugli,
            display: handle,
            legend_min: lo,
            legend_max: hi,
            units,
            amplification: 1.0,
            colouring: "Grayscale ramp over Butteraugli's own per-pixel distances from \
                        `--rawdistmap`, black at the legend minimum and white at the maximum. \
                        The tool's false-colour rendering was unavailable."
                .to_string(),
        }))
    }

    /// Write a display buffer into the scratch directory and describe it.
    ///
    /// The handle is a **scratch-relative path with forward slashes**, which is the artifact
    /// handle convention the worker and the app already share.
    fn publish(
        &self,
        scratch_dir: &Path,
        name: &str,
        width: u32,
        height: u32,
        rgba8: &[u8],
    ) -> DoResult<PixelBufferDesc> {
        let handle = format!("metrics/{}/{name}.rgba", self.request_id_for_handles());
        let path = scratch_dir.join(handle.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| {
                DoError::new(
                    ErrorCode::Io,
                    format!("could not create {}: {e}", dir.display()),
                )
            })?;
        }
        std::fs::write(&path, rgba8).map_err(|e| {
            DoError::new(
                ErrorCode::Io,
                format!("could not write the difference map {}: {e}", path.display()),
            )
        })?;
        Ok(PixelBufferDesc {
            handle,
            width,
            height,
            channels: 4,
            format: SampleFormat::U8,
            stride: width * 4,
            premultiplied: false,
            interpretation: "srgb8-display".to_string(),
        })
    }

    fn request_id_for_handles(&self) -> u64 {
        // The working directory is `<scratch>/metrics/<request_id>/work`; reuse that id so a
        // map and its working PNGs sit together and are cleaned up together.
        self.work_dir
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    }
}

fn work_dir(scratch_dir: &Path, request_id: u64) -> PathBuf {
    scratch_dir
        .join("metrics")
        .join(request_id.to_string())
        .join("work")
}

fn background_name(bg: CompositeBackground) -> &'static str {
    match bg {
        CompositeBackground::Black => "black",
        CompositeBackground::White => "white",
        CompositeBackground::Custom { .. } => "a custom colour",
    }
}

fn map_name(kind: DifferenceMapKind) -> &'static str {
    match kind {
        DifferenceMapKind::Butteraugli => "butteraugli",
        DifferenceMapKind::AbsRgb => "abs-rgb",
        DifferenceMapKind::AbsLuma => "abs-luma",
        DifferenceMapKind::AbsChroma => "abs-chroma",
        DifferenceMapKind::Alpha => "alpha",
    }
}

fn normalise_amplification(v: Option<f64>) -> f64 {
    match v {
        Some(a) if a.is_finite() && a > 0.0 => a,
        _ => DEFAULT_AMPLIFICATION,
    }
}

/// Preserve request order while dropping repeats — a request may name a metric twice.
fn dedup<T: Copy + PartialEq>(v: &[T]) -> Vec<T> {
    let mut out: Vec<T> = Vec::with_capacity(v.len());
    for x in v {
        if !out.contains(x) {
            out.push(*x);
        }
    }
    out
}

#[cfg(test)]
mod tests;
