//! Processing pipeline orchestration: orientation, crop, resize, denoise, sharpen, colour,
//! metadata, encode, verify, change summary.
//!
//! This module defines the **engine boundary** called by `do-worker`.
//!
//! # Fixed operation order
//!
//! ```text
//! decode
//!   → orientation   (applied exactly once; the EXIF tag is rewritten to 1)
//!   → crop          (explicit rectangle, in oriented coordinates)
//!   → denoise       (bilateral or non-local means; off by default; masks apply)
//!   → resize        (named kernels; optional linear light; premultiplied alpha)
//!   → sharpen       (unsharp mask; off by default; masks apply, rescaled)
//!   → colour        (ICC action: preserve / assign / convert / strip / embed)
//!   → metadata      (policy filtering, structural rewrite, optional sidecar)
//!   → encode
//!   → verify        (independent decoder; numeric compare at source precision)
//!   → change summary + cache key
//! ```
//!
//! The order is deterministic and is what the UI shows. Denoise runs *before* resize so
//! that noise is not resampled into structure; sharpening runs *after* resize so it
//! operates at output scale. See `docs/dev/pipeline.md`.
//!
//! # What this crate will not do
//!
//! * It never flattens frames, drops pages or silently uses the first frame.
//! * It never tone-maps unless [`do_types::color::HdrPolicy::ToneMap`] was chosen.
//! * It never reports "lossless" from a parameter flag: verification decodes the artifact
//!   with an independent decoder and compares samples at source precision.
//! * It never invents a density, a profile name or a byte count.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod cachekey;
pub mod geometry;
pub mod histogram;
pub mod masks;
pub mod preprocess;
pub mod provider;
pub mod resample;
/// Optimize-to-Target hosted on the pipeline (workstream F; see `src/target.rs`).
pub mod target;
pub mod validate;

use do_codecs::api::{Decoded, EncodeInput, FrameSelection, MetadataBlobs};
use do_color::profiles::ProfileStore;
use do_metadata::container::{MetadataBundle, NativeText};
use do_metadata::policy::RewriteContext;
use do_raster::{Raster, RasterSequence, Samples};
use do_types::capability::{CapabilityRegistry, ResourceLimits};
use do_types::color::{BuiltinProfile, HdrPolicy, IccAction};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::Format;
use do_types::geometry::{Orientation, OrientationPolicy, ResizeMode};
use do_types::inspect::ImageInfo;
use do_types::job::{Progress, Stage, Verification};
use do_types::metadata::MetadataChange;
use do_types::metrics::{Histogram, HistogramStage};
use do_types::preview::{
    ByteCount, PixelBufferDesc, PreviewFidelity, PreviewRequest, PreviewResult, SampleFormat,
};
use do_types::settings::{
    ChangeCategory, ChangeEntry, ChangeSummary, ExportSettings, LossContract, MultiImagePolicy,
    ProtectionMasks,
};
use do_types::EngineId;
use provider::CodecProvider;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Cooperative cancellation token shared with codec adapters.
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    /// New, not cancelled.
    pub fn new() -> Self {
        Self::default()
    }
    /// Request cancellation.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    /// True if cancelled.
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
    /// Err(Canceled) if cancelled.
    pub fn check(&self) -> DoResult<()> {
        if self.is_cancelled() {
            Err(DoError::canceled())
        } else {
            Ok(())
        }
    }
}

/// Progress sink implemented by the worker.
pub trait ProgressSink: Send {
    /// Report a stage/progress update.
    fn report(&mut self, stage: Stage, progress: Progress, message: Option<String>);
}

/// Runtime environment for a pipeline invocation.
pub struct Env<'a> {
    /// Directory containing bundled native libraries and helper executables
    /// (the `bin/` directory of the native bundle — same convention as
    /// [`do_codecs::CodecContext::native_bin_dir`]).
    pub native_dir: PathBuf,
    /// Scratch directory owned by the app; all artifacts are written beneath it.
    pub scratch_dir: PathBuf,
    /// Cancellation.
    pub cancel: Cancel,
    /// Progress sink.
    pub progress: &'a mut dyn ProgressSink,
    /// Resource limits.
    pub limits: do_types::capability::ResourceLimits,
}

impl Env<'_> {
    fn stage(&mut self, stage: Stage, fraction: f32, message: Option<String>) {
        self.progress.report(
            stage,
            Progress::Fraction {
                value: fraction.clamp(0.0, 1.0),
            },
            message,
        );
    }
    fn vips(&self) -> DoResult<&'static do_vips::Vips> {
        do_vips::Vips::load(&self.native_dir)
    }
}

/// Result of an export.
#[derive(Debug, Clone)]
pub struct ExportOutput {
    /// Complete encoded artifact path (inside scratch_dir).
    pub artifact: PathBuf,
    /// Cache key (source digest + settings digest + engine versions + profile digest).
    pub cache_key: String,
    /// Verification.
    pub verification: Verification,
    /// Changes applied.
    pub changes: ChangeSummary,
    /// Engines used with versions.
    pub engines: Vec<(EngineId, String)>,
    /// Extra artifacts for separate-files export.
    pub extra: Vec<(u32, PathBuf)>,
    /// Metadata report.
    pub metadata_changes: Vec<MetadataChange>,
    /// Sidecar JSON path if written.
    pub sidecar: Option<PathBuf>,
}

/// Result of a thumbnail render: RGBA8 sRGB buffer written to a scratch file.
#[derive(Debug, Clone)]
pub struct ThumbnailOutput {
    /// Path of raw RGBA8 buffer.
    pub artifact: PathBuf,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

// ---------------------------------------------------------------------------------------
// frame processing
// ---------------------------------------------------------------------------------------

/// One processed frame plus everything the report and the cache key need.
#[derive(Debug, Clone)]
pub struct ProcessedFrame {
    /// The samples ready for the encoder.
    pub raster: Raster,
    /// ICC bytes the encoder should embed, if any.
    pub embed_icc: Option<Vec<u8>>,
    /// True when geometry changed (drives thumbnail/maker-note metadata decisions).
    pub geometry_changed: bool,
    /// Orientation value to stamp into the output metadata.
    pub orientation_out: Option<u16>,
    /// Change entries produced while processing this frame.
    pub entries: Vec<ChangeEntry>,
    /// Honest notes.
    pub notes: Vec<String>,
    /// Warnings.
    pub warnings: Vec<String>,
    /// ICC digests that took part, for the cache key.
    pub profile_digests: Vec<String>,
}

fn builtin_twin(store: &ProfileStore, digest: &str) -> Option<BuiltinProfile> {
    const ALL: &[BuiltinProfile] = &[
        BuiltinProfile::Srgb,
        BuiltinProfile::SrgbLinear,
        BuiltinProfile::DisplayP3,
        BuiltinProfile::ClayRgb1998,
        BuiltinProfile::LargeRgb,
        BuiltinProfile::Rec2020,
        BuiltinProfile::Gray22,
        BuiltinProfile::GraySrgb,
        BuiltinProfile::LabD50,
    ];
    ALL.iter().copied().find(|p| {
        store
            .builtin(*p)
            .map(|l| l.digest() == digest)
            .unwrap_or(false)
    })
}

/// Run the fixed operation order on one frame.
///
/// `orientation` is the source's EXIF orientation; `masks` are in oriented, pre-crop
/// coordinates as documented on [`do_types::settings::MaskRegion`].
#[allow(clippy::too_many_arguments)]
pub fn process_frame(
    vips: &'static do_vips::Vips,
    store: &ProfileStore,
    raster: &Raster,
    settings: &ExportSettings,
    masks: &ProtectionMasks,
    orientation: Orientation,
    cancel: &Cancel,
) -> DoResult<ProcessedFrame> {
    let mut entries = Vec::new();
    let mut notes = Vec::new();
    let mut warnings = Vec::new();
    let mut profile_digests = Vec::new();
    let mut geometry_changed = false;
    let g = &settings.geometry;

    // ---- orientation --------------------------------------------------------------
    cancel.check()?;
    let (mut current, orientation_out) = match g.orientation {
        OrientationPolicy::Apply => {
            if orientation.0 != 1 {
                geometry_changed = true;
                entries.push(ChangeEntry {
                    category: ChangeCategory::Geometry,
                    summary: format!(
                        "EXIF orientation {} applied to the pixels; tag rewritten to 1",
                        orientation.0
                    ),
                    lossy: false,
                });
            }
            (
                geometry::apply_orientation(raster, orientation)?,
                Some(1u16),
            )
        }
        OrientationPolicy::PreserveTag => {
            if orientation.0 != 1 {
                notes.push(format!(
                    "pixels left as stored; EXIF orientation {} preserved",
                    orientation.0
                ));
            }
            (raster.clone(), Some(u16::from(orientation.0)))
        }
    };

    // Protection map at oriented, pre-crop size.
    let mask_map = masks::build(masks, current.width, current.height);

    // ---- crop ---------------------------------------------------------------------
    let mut mask_map = mask_map;
    if let Some(rect) = g.crop {
        cancel.check()?;
        current = geometry::apply_crop(&current, rect)?;
        geometry_changed = true;
        entries.push(ChangeEntry {
            category: ChangeCategory::Geometry,
            summary: format!(
                "cropped to {}×{} at ({}, {})",
                rect.width, rect.height, rect.x, rect.y
            ),
            lossy: true,
        });
        if let Some(m) = &mask_map {
            // Crop the protection map the same way so it keeps tracking the pixels.
            let mut values = Vec::with_capacity((rect.width * rect.height) as usize);
            for y in rect.y..rect.y + rect.height {
                for x in rect.x..rect.x + rect.width {
                    values.push(m.at(x, y));
                }
            }
            mask_map = Some(masks::MaskMap {
                width: rect.width,
                height: rect.height,
                values,
            });
        }
    }

    // ---- denoise (before resize) ---------------------------------------------------
    cancel.check()?;
    let (denoised, denoise_report) =
        preprocess::denoise(&current, &settings.preprocess.denoise, mask_map.as_ref())?;
    current = denoised;
    if let Some(r) = denoise_report {
        entries.push(ChangeEntry {
            category: ChangeCategory::Denoise,
            summary: r.summary,
            lossy: true,
        });
        notes.extend(r.notes);
    }

    // ---- resize --------------------------------------------------------------------
    let plan = geometry::plan_resize(
        &g.resize,
        g.rounding,
        g.allow_upscale,
        current.width,
        current.height,
    )?;
    if !plan.identity || plan.crop_after.is_some() {
        cancel.check()?;
        let before = (current.width, current.height);

        // Linear-light resampling is an explicit, colour-managed operation.
        let linear_round_trip = if settings.color.linear_light_resampling {
            let (source, label, mut w) =
                do_color::resolve_source(store, &current, &settings.color)?;
            warnings.append(&mut w);
            let twin = builtin_twin(store, source.digest()).ok_or_else(|| {
                DoError::new(
                    ErrorCode::UnsupportedVariant,
                    "linear-light resampling needs a colorimetry this build can linearise",
                )
                .with_detail(format!(
                    "the source resolves to {label}, which is not one of the bundled profiles, \
                     so a matching linear-TRC profile cannot be generated"
                ))
                .with_suggestion(
                    "Convert to a bundled profile first, or turn linear-light resampling off",
                )
            })?;
            let linear = do_color::linear_variant_of(store, twin)?;
            profile_digests.push(source.digest().to_string());
            profile_digests.push(linear.digest().to_string());
            let (lin_raster, _) = do_color::convert_to_precision(
                &current,
                &source,
                &linear,
                do_color::ConvertRequest {
                    high_precision: true,
                    ..Default::default()
                },
                SampleFormat::F32,
            )?;
            current = lin_raster;
            Some((source, linear))
        } else {
            None
        };

        current =
            resample::resize_raster(vips, &current, &plan, g.kernel, g.premultiply_for_filtering)?;

        if let Some((source, linear)) = linear_round_trip {
            let (back, _) = do_color::convert_to_precision(
                &current,
                &linear,
                &source,
                do_color::ConvertRequest {
                    high_precision: true,
                    ..Default::default()
                },
                raster.samples.format(),
            )?;
            current = back;
        }

        geometry_changed = true;
        entries.push(ChangeEntry {
            category: ChangeCategory::Geometry,
            summary: format!(
                "{}×{} → {}×{} ({}{}{})",
                before.0,
                before.1,
                current.width,
                current.height,
                resample::kernel_label(g.kernel),
                if settings.color.linear_light_resampling {
                    ", linear light"
                } else {
                    ""
                },
                if g.premultiply_for_filtering && raster.has_alpha() {
                    ", premultiplied alpha"
                } else {
                    ""
                }
            ),
            lossy: true,
        });
        if let Some(m) = &mask_map {
            mask_map = Some(masks::scale_to(m, current.width, current.height));
        }
    }

    // ---- sharpen (after resize) ----------------------------------------------------
    if let Some(s) = &settings.preprocess.sharpen {
        cancel.check()?;
        let (sharpened, report) = preprocess::sharpen(&current, s, mask_map.as_ref())?;
        current = sharpened;
        entries.push(ChangeEntry {
            category: ChangeCategory::Sharpening,
            summary: report.summary,
            lossy: true,
        });
        notes.extend(report.notes);
    }

    // ---- HDR (explicit path only) ---------------------------------------------------
    if let HdrPolicy::ToneMap {
        operator,
        target_nits,
    } = &settings.color.hdr
    {
        let signal = do_color::detect_hdr(current.color.cicp, current.color.icc.as_deref());
        if signal.is_hdr() {
            cancel.check()?;
            let linear = current.to_f32();
            let mut linear = linear;
            linear.color.linear = true;
            let (mapped, report) = do_color::tone_map_linear(&linear, *operator, *target_nits)?;
            current = mapped;
            entries.push(ChangeEntry {
                category: ChangeCategory::Gamut,
                summary: report.summary.clone(),
                lossy: true,
            });
            notes.push(format!(
                "tone mapping was requested explicitly: {}",
                report.summary
            ));
        }
    }

    // ---- colour --------------------------------------------------------------------
    cancel.check()?;
    let out_format = current.samples.format();
    let icc = do_color::apply_icc_action(store, &current, &settings.color, out_format)?;
    if let Some(spec) = &icc.transform {
        profile_digests.push(spec.from_digest.clone());
        profile_digests.push(spec.to_digest.clone());
    }
    if let Some(bytes) = &icc.embed_icc {
        profile_digests.push(do_codecs::digest_hex(bytes));
    }
    current = icc.raster;
    notes.extend(icc.notes.clone());
    warnings.extend(icc.warnings.clone());
    if !matches!(settings.color.icc, IccAction::Preserve) {
        entries.push(ChangeEntry {
            category: ChangeCategory::Gamut,
            summary: icc.interpretation.clone(),
            lossy: icc.converted,
        });
    }

    // ---- alpha flattening (explicit only) -------------------------------------------
    if current.has_alpha()
        && validate::format_alpha(settings.encode.format()) == validate::AlphaCapability::None
    {
        match settings.flatten_rgb {
            Some(rgb) => {
                current = do_color::flatten_alpha(&current, rgb)?;
                entries.push(ChangeEntry {
                    category: ChangeCategory::Alpha,
                    summary: format!(
                        "alpha flattened onto #{:02X}{:02X}{:02X}",
                        rgb[0], rgb[1], rgb[2]
                    ),
                    lossy: true,
                });
            }
            None => {
                return Err(DoError::new(
                    ErrorCode::IncompatibleParameters,
                    format!(
                        "the image has alpha but {} cannot store it and no flattening background was chosen",
                        settings.encode.format().display_name()
                    ),
                )
                .with_suggestion("Choose a background colour or a destination with alpha"))
            }
        }
    }

    profile_digests.sort();
    profile_digests.dedup();
    Ok(ProcessedFrame {
        raster: current,
        embed_icc: icc.embed_icc,
        geometry_changed,
        orientation_out,
        entries,
        notes,
        warnings,
        profile_digests,
    })
}

// ---------------------------------------------------------------------------------------
// metadata plumbing
// ---------------------------------------------------------------------------------------

fn blobs_to_bundle(b: &MetadataBlobs) -> MetadataBundle {
    MetadataBundle {
        exif: b.exif.clone(),
        xmp: b.xmp.clone(),
        iptc: b.iptc.clone(),
        icc: b.icc.clone(),
        native_text: b
            .native_text
            .iter()
            .map(|(k, v)| NativeText {
                kind: "native text".to_string(),
                keyword: k.clone(),
                text: Some(v.clone()),
                raw: v.as_bytes().to_vec(),
            })
            .collect(),
        warnings: Vec::new(),
    }
}

fn bundle_to_blobs(b: &MetadataBundle, embed_icc: Option<Vec<u8>>) -> MetadataBlobs {
    MetadataBlobs {
        icc: embed_icc,
        exif: b.exif.clone(),
        xmp: b.xmp.clone(),
        iptc: b.iptc.clone(),
        native_text: b
            .native_text
            .iter()
            .filter_map(|t| t.text.clone().map(|v| (t.keyword.clone(), v)))
            .collect(),
    }
}

// ---------------------------------------------------------------------------------------
// entry points
// ---------------------------------------------------------------------------------------

/// Probe every engine and build the capability registry.
///
/// Delegates to [`do_capabilities::probe`], which is the single implementation of the
/// registry: it probes engine versions from the engines themselves, decides availability
/// by loading libvips / looking for each helper executable in this installation, derives
/// the per-format contracts from `do_codecs::registry`, and fills in the `ParameterSpec`
/// tables and `probed_at`. This function used to assemble a partial registry of its own —
/// it now adds nothing, so that duplicate can no longer drift away from the real one.
///
/// The limits reported are this invocation's [`Env::limits`], and the engines are probed
/// against [`Env::native_dir`] (the bundle's `bin/` directory).
pub fn probe(env: &mut Env<'_>) -> DoResult<CapabilityRegistry> {
    env.stage(Stage::Inspecting, 0.0, Some("probing engines".into()));
    let ctx = do_codecs::context::CodecContext::new(env.native_dir.clone())
        .with_limits(env.limits.clone());
    let registry = do_capabilities::probe(&ctx);
    env.stage(Stage::Complete, 1.0, None);
    Ok(registry)
}

fn sniff_format(path: &Path) -> DoResult<Format> {
    let bytes = std::fs::read(path).map_err(|e| {
        DoError::new(
            ErrorCode::Io,
            format!("could not read {}: {e}", path.display()),
        )
    })?;
    do_codecs::sniff(&bytes).ok_or_else(|| {
        DoError::new(
            ErrorCode::UnrecognizedInput,
            format!("{} is not a format this build recognises", path.display()),
        )
    })
}

/// Inspect a source file.
///
/// Every field the source does not state stays `None`: this never invents a density or a
/// profile description.
pub fn inspect(env: &mut Env<'_>, path: &Path) -> DoResult<ImageInfo> {
    env.stage(Stage::Inspecting, 0.0, None);
    let p = provider::resolve(&env.native_dir, &env.limits);
    let format = sniff_format(path)?;
    let decoder = provider::require_decoder(p.as_ref(), format)?;
    let info = decoder.inspect(path, &env.limits)?;
    env.stage(Stage::Complete, 1.0, None);
    Ok(info)
}

/// Validate settings for a source and produce the change summary without doing work.
pub fn validate(
    env: &mut Env<'_>,
    path: &Path,
    settings: &ExportSettings,
) -> DoResult<(ChangeSummary, Vec<DoError>, Vec<String>)> {
    let info = inspect(env, path)?;
    Ok(validate::evaluate(
        &info,
        settings,
        &ProtectionMasks::default(),
    ))
}

fn decode_frames(
    p: &dyn CodecProvider,
    path: &Path,
    info: &ImageInfo,
    settings: &ExportSettings,
    frame: Option<u32>,
    limits: &ResourceLimits,
    cancel: &Cancel,
) -> DoResult<Decoded> {
    let decoder = provider::require_decoder(p, info.format)?;
    let selection = match (frame, settings.multi_image.policy) {
        (Some(i), _) => FrameSelection::Index(i),
        (None, MultiImagePolicy::SelectIndex) => FrameSelection::Index(settings.multi_image.index),
        // PreserveAll and SeparateFiles both need every frame; neither ever takes "the
        // first one" as a shortcut.
        (None, _) => FrameSelection::All,
    };
    let c = cancel.clone();
    decoder.decode(path, selection, limits, &move || c.is_cancelled())
}

fn write_artifact(scratch: &Path, name: &str, bytes: &[u8]) -> DoResult<PathBuf> {
    std::fs::create_dir_all(scratch)
        .map_err(|e| DoError::new(ErrorCode::Io, format!("could not create scratch dir: {e}")))?;
    let path = scratch.join(name);
    std::fs::write(&path, bytes).map_err(|e| {
        DoError::new(
            ErrorCode::Io,
            format!("could not write {}: {e}", path.display()),
        )
    })?;
    Ok(path)
}

/// Independently re-read the written artifact and state what that established.
///
/// Two routes, tried in order:
///
/// 1. **`do_codecs::verify`**, when the provider is backed by the real registry
///    ([`provider::CodecProvider::codec_context`]). That module owns the
///    independent-reader table and the three checks a contract can need — byte
///    reconstruction of a stored JPEG, a sample-exact compare at native precision, and a
///    plain reopen — and it covers formats the registry lists only one *adapter* for.
/// 2. **The registry's second decoder**, as before, for a provider that has no context —
///    every test double, whose `Fake*` adapters are the only readers that exist in a unit
///    test.
///
/// Route 1 is new in integration pass I1. Before it, a `ReversibleJpegStorage` export
/// reported `NotVerified` ("this build has no decoder for JPEG XL other than the encoding
/// engine") while `do_codecs::verify::verify_jpeg_reconstruction` sat unused — so the one
/// contract in the application whose whole point is a verified byte reconstruction was
/// never verified. WebP and JPEG XL were in the same position.
#[allow(clippy::too_many_arguments)]
fn verify_output(
    p: &dyn CodecProvider,
    artifact: &Path,
    dest: Format,
    encoder_engine: EngineId,
    processed: &Raster,
    contract: LossContract,
    source_jpeg: Option<&[u8]>,
    limits: &ResourceLimits,
    cancel: &Cancel,
) -> Verification {
    if let Some(ctx) = p.codec_context() {
        if let Some(v) = verify_with_do_codecs(
            ctx,
            artifact,
            dest,
            encoder_engine,
            processed,
            contract,
            source_jpeg,
            limits,
            cancel,
        ) {
            return v;
        }
    }
    let independent = p.verification_decoder_for(dest, encoder_engine);
    let decoder = match independent {
        Some(d) => d,
        None => {
            return Verification::NotVerified {
                reason: format!(
                    "this build has no decoder for {} other than the encoding engine, so the check would not be independent",
                    dest.display_name()
                ),
            }
        }
    };
    let c = cancel.clone();
    let decoded = match decoder.decode(artifact, FrameSelection::All, limits, &move || {
        c.is_cancelled()
    }) {
        Ok(d) => d,
        Err(e) => {
            return Verification::NotVerified {
                reason: format!("the output could not be reopened: {}", e.message),
            }
        }
    };
    let engine = decoder.probe().id;
    let Ok(first) = decoded.first() else {
        return Verification::NotVerified {
            reason: "the verification decoder produced no frames".to_string(),
        };
    };

    let wants_exact = matches!(
        contract,
        LossContract::DecodedSampleLossless | LossContract::OriginalPreservation
    );
    if !wants_exact {
        return Verification::Reopened { decoder: engine };
    }
    match processed.compare_exact(first) {
        Ok((mismatches, max_abs_diff)) => Verification::SampleExact {
            decoder: engine,
            samples_compared: processed.samples.len() as u64,
            mismatches,
            max_abs_diff,
        },
        Err(e) => Verification::NotVerified {
            reason: format!("a sample-exact comparison was not possible: {}", e.message),
        },
    }
}

/// Verification through `do_codecs::verify`, or `None` to fall through to the registry.
///
/// `None` means this build genuinely has nothing better for this format — there is no
/// independent reader, or the only one *is* the engine that wrote the file, which would
/// make the check a tautology. Every other outcome, including a failure, is a
/// [`Verification`] with the reason stated.
///
/// The artifact is re-read **from disk** rather than verified against the encoder's
/// in-memory buffer, so what is checked is the bytes that were actually written.
#[allow(clippy::too_many_arguments)]
fn verify_with_do_codecs(
    ctx: &do_codecs::context::CodecContext,
    artifact: &Path,
    dest: Format,
    encoder_engine: EngineId,
    processed: &Raster,
    contract: LossContract,
    source_jpeg: Option<&[u8]>,
    limits: &ResourceLimits,
    cancel: &Cancel,
) -> Option<Verification> {
    let independent = do_codecs::verify::independent_engine(dest)?;
    if independent == encoder_engine {
        // Asking the engine that wrote the file whether it likes its own output proves
        // nothing; say so through the registry path's wording instead of inventing a
        // second one.
        return None;
    }
    let bytes = match std::fs::read(artifact) {
        Ok(b) => b,
        Err(e) => {
            return Some(Verification::NotVerified {
                reason: format!("the written artifact could not be re-read for verification: {e}"),
            })
        }
    };

    // ---- reversible JPEG storage -------------------------------------------------------
    // The promise is byte identity of the *original JPEG* after reconstruction, which no
    // amount of sample comparison can establish. `jxl-oxide` performs the reconstruction,
    // and it is a separate implementation from the libjxl/`cjxl` side that wrote the file,
    // so a matching digest is evidence rather than a tautology.
    if contract == LossContract::ReversibleJpegStorage {
        if dest != Format::Jxl {
            return Some(Verification::NotVerified {
                reason: format!(
                    "reversible JPEG storage is only defined for JPEG XL, not {}",
                    dest.display_name()
                ),
            });
        }
        let Some(original) = source_jpeg else {
            return Some(Verification::NotVerified {
                reason: "the source was not a JPEG, so there is no original stream to \
                         reconstruct and compare"
                    .to_string(),
            });
        };
        return Some(
            match do_codecs::verify::verify_jpeg_reconstruction(&bytes, original) {
                Ok(c) => Verification::JpegReconstruction {
                    source_digest: c.original_digest,
                    reconstructed_digest: c.reconstructed_digest,
                    matched: c.byte_identical,
                },
                Err(e) => Verification::NotVerified {
                    reason: format!(
                        "the JPEG stored in this JPEG XL could not be reconstructed: {}",
                        e.message
                    ),
                },
            },
        );
    }

    // ---- sample-exact contracts --------------------------------------------------------
    if matches!(
        contract,
        LossContract::DecodedSampleLossless | LossContract::OriginalPreservation
    ) {
        return Some(
            match do_codecs::verify::verify_lossless(ctx, dest, &bytes, processed, limits) {
                Ok(v) => Verification::SampleExact {
                    decoder: v.verified_by,
                    samples_compared: processed.samples.len() as u64,
                    mismatches: v.mismatched_samples,
                    max_abs_diff: v.max_abs_difference,
                },
                Err(e) => Verification::NotVerified {
                    reason: format!(
                        "a sample-exact comparison against an independent decode was not \
                         possible: {}",
                        e.message
                    ),
                },
            },
        );
    }

    // ---- lossy contracts ---------------------------------------------------------------
    // Nothing to compare against, but "a different implementation parsed every frame of
    // this file and got a picture out" is still worth stating — it is what rules out a
    // structurally invalid container that only the writer's own reader accepts.
    // `reopen_all`, not `reopen`: an animation's later frames must be read too, or the
    // claim would cover frame 0 and be silent about the rest.
    let c = cancel.clone();
    match do_codecs::verify::reopen_all(ctx, dest, &bytes, limits, &move || c.is_cancelled()) {
        Ok(frames) if !frames.is_empty() => Some(Verification::Reopened {
            decoder: independent,
        }),
        Ok(_) => Some(Verification::NotVerified {
            reason: "the independent decoder produced no frames".to_string(),
        }),
        Err(e) => Some(Verification::NotVerified {
            reason: format!(
                "the output could not be reopened by an independent decoder: {}",
                e.message
            ),
        }),
    }
}

/// Full export pipeline.
pub fn export(
    env: &mut Env<'_>,
    path: &Path,
    settings: &ExportSettings,
    masks: &ProtectionMasks,
    frame: Option<u32>,
    reuse_cache_key: Option<&str>,
) -> DoResult<ExportOutput> {
    let p = provider::resolve(&env.native_dir, &env.limits);
    let store = ProfileStore::new();
    let vips = env.vips()?;

    env.stage(Stage::Inspecting, 0.0, None);
    let format = sniff_format(path)?;
    let decoder = provider::require_decoder(p.as_ref(), format)?;
    let info = decoder.inspect(path, &env.limits)?;

    let (mut summary, errors, warnings) = validate::evaluate(&info, settings, masks);
    validate::require_ok(&errors)?;

    let dest = settings.encode.format();
    let mut engines: Vec<(EngineId, String)> = vec![(EngineId::Libvips, vips.version_string())];
    engines.push((EngineId::Lcms2, do_color::lcms_version()));

    env.stage(Stage::Decoding, 0.1, None);
    let decoded = decode_frames(
        p.as_ref(),
        path,
        &info,
        settings,
        frame,
        &env.limits,
        &env.cancel,
    )?;
    engines.push(decode_engine(vips, decoded.decoded_by, decoder.as_ref()));
    for note in &decoded.notes {
        summary.contract_notes.push(note.clone());
    }

    env.stage(Stage::Processing, 0.3, None);
    let orientation = info.orientation.unwrap_or(Orientation::NORMAL);
    let mut processed = Vec::with_capacity(decoded.sequence.frames.len());
    let mut profile_digests: Vec<String> = Vec::new();
    let mut extra_notes: Vec<String> = Vec::new();
    for f in &decoded.sequence.frames {
        let out = process_frame(vips, &store, f, settings, masks, orientation, &env.cancel)?;
        profile_digests.extend(out.profile_digests.clone());
        extra_notes.extend(out.notes.clone());
        processed.push(out);
    }
    let first = processed
        .first()
        .ok_or_else(|| DoError::new(ErrorCode::MalformedInput, "the decoder produced no frames"))?;
    // Frame-level change entries are identical across frames (the same settings ran);
    // report them once.
    for e in &first.entries {
        if !summary.entries.iter().any(|x| x.summary == e.summary) {
            summary.entries.push(e.clone());
        }
    }
    summary.entries.sort_by_key(|e| e.category);

    // ---- metadata ------------------------------------------------------------------
    let source_bundle = blobs_to_bundle(&decoded.metadata);
    let density = geometry::effective_density(info.density, &settings.geometry.density);
    let ctx = RewriteContext {
        dest_format: dest,
        out_width: first.raster.width,
        out_height: first.raster.height,
        orientation: first.orientation_out,
        resolution: density.and_then(geometry::exif_resolution),
        geometry_changed: first.geometry_changed,
    };
    let policy_out = do_metadata::policy::apply(&source_bundle, &settings.metadata.policy, &ctx)?;
    let blobs = bundle_to_blobs(&policy_out.bundle, first.embed_icc.clone());

    // ---- cache key ------------------------------------------------------------------
    // The key must be computed exactly like `preview` computes it, or an exact preview
    // artifact can never be reused by export. Both call `key_engines` and both normalise
    // the frame the same way (see `key_frame`).
    let encoder = p.encoder_for(dest, None)?;
    let encoder_engine = encoder.probe().id;
    profile_digests.sort();
    profile_digests.dedup();
    let key = cachekey::cache_key(&cachekey::CacheKeyInputs {
        source_digest: &info.file_digest,
        settings,
        masks,
        frame: key_frame(frame, decoded.sequence.frames.len()),
        engines: &key_engines(vips, decoded.decoded_by, encoder.as_ref()),
        profile_digests: &profile_digests,
    });
    if let Some(existing) = reuse_cache_key {
        if existing != key {
            extra_notes.push(
                "the cached artifact offered for reuse did not match the current inputs and was ignored"
                    .to_string(),
            );
        }
    }

    // ---- encode ---------------------------------------------------------------------
    env.stage(Stage::Encoding, 0.6, None);
    let cancel = env.cancel.clone();
    let is_cancelled = move || cancel.is_cancelled();

    let mut extra: Vec<(u32, PathBuf)> = Vec::new();
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "image".to_string());
    let ext = dest.default_extension();

    let (artifact, main_encoded) =
        if settings.multi_image.policy == MultiImagePolicy::SeparateFiles && processed.len() > 1 {
            let mut first_path = None;
            let mut first_encoded = None;
            for (i, pf) in processed.iter().enumerate() {
                let seq = RasterSequence {
                    canvas_width: pf.raster.width,
                    canvas_height: pf.raster.height,
                    frames: vec![pf.raster.clone()],
                    is_animation: false,
                    loop_count: 0,
                };
                let input = EncodeInput {
                    sequence: &seq,
                    metadata: &blobs,
                    density,
                    orientation: pf.orientation_out.map(|o| Orientation(o as u8)),
                    source_jpeg: decoded.source_jpeg.as_deref(),
                    source_format: Some(info.format),
                };
                let enc = encoder.encode(&input, &settings.encode, &is_cancelled)?;
                let name = format!("{stem}.{key:.16}.{i}.{ext}");
                let out = write_artifact(&env.scratch_dir, &name, &enc.bytes)?;
                if i == 0 {
                    first_path = Some(out);
                    first_encoded = Some(enc);
                } else {
                    extra.push((i as u32, out));
                }
            }
            (
                first_path.expect("at least one frame"),
                first_encoded.expect("encoded"),
            )
        } else {
            let seq = RasterSequence {
                canvas_width: first.raster.width,
                canvas_height: first.raster.height,
                frames: processed.iter().map(|p| p.raster.clone()).collect(),
                is_animation: decoded.sequence.is_animation,
                loop_count: decoded.sequence.loop_count,
            };
            let input = EncodeInput {
                sequence: &seq,
                metadata: &blobs,
                density,
                orientation: first.orientation_out.map(|o| Orientation(o as u8)),
                source_jpeg: decoded.source_jpeg.as_deref(),
                source_format: Some(info.format),
            };
            let enc = encoder.encode(&input, &settings.encode, &is_cancelled)?;
            let name = format!("{stem}.{key:.16}.{ext}");
            let out = write_artifact(&env.scratch_dir, &name, &enc.bytes)?;
            (out, enc)
        };

    for (id, version) in &main_encoded.engines {
        engines.push((*id, version.clone()));
    }
    engines.sort();
    engines.dedup();

    let mut metadata_changes = policy_out.changes;
    for (kind, why) in &main_encoded.not_embedded {
        metadata_changes.push(MetadataChange {
            block: do_metadata::kind_name(*kind).to_string(),
            field: "(whole block)".to_string(),
            action: do_types::metadata::MetadataAction::Dropped,
            reason: why.clone(),
        });
    }

    // ---- sidecar ---------------------------------------------------------------------
    let sidecar = if settings.metadata.write_sidecar {
        let json = do_metadata::sidecar::to_string(
            &path.display().to_string(),
            &source_bundle,
            &metadata_changes,
        );
        Some(write_artifact(
            &env.scratch_dir,
            &format!("{stem}.{key:.16}.metadata.json"),
            json.as_bytes(),
        )?)
    } else {
        None
    };

    // ---- verify -----------------------------------------------------------------------
    env.stage(Stage::Verifying, 0.9, None);
    let verification = verify_output(
        p.as_ref(),
        &artifact,
        dest,
        encoder_engine,
        &first.raster,
        settings.contract,
        decoded.source_jpeg.as_deref(),
        &env.limits,
        &env.cancel,
    );
    if let Verification::SampleExact { mismatches, .. } = &verification {
        if *mismatches > 0 {
            return Err(DoError::new(
                ErrorCode::VerificationFailed,
                format!(
                    "the export claimed sample losslessness but {mismatches} samples differ after re-decoding"
                ),
            )
            .with_detail(format!("artifact {}", artifact.display())));
        }
    }

    summary.contract_notes.extend(extra_notes);
    summary.contract_notes.extend(warnings);
    summary
        .contract_notes
        .extend(main_encoded.notes.iter().cloned());

    env.stage(Stage::Complete, 1.0, None);
    Ok(ExportOutput {
        artifact,
        cache_key: key,
        verification,
        changes: summary,
        engines,
        extra,
        metadata_changes,
        sidecar,
    })
}

fn write_display_buffer(
    scratch: &Path,
    name: &str,
    raster: &Raster,
    interpretation: &str,
) -> DoResult<PixelBufferDesc> {
    let rgba = do_color::ensure_rgba8(raster)?;
    let Samples::U8(bytes) = &rgba.samples else {
        return Err(DoError::internal("display buffers are 8-bit"));
    };
    write_artifact(scratch, name, bytes)?;
    Ok(PixelBufferDesc {
        handle: name.to_string(),
        width: rgba.width,
        height: rgba.height,
        channels: 4,
        format: SampleFormat::U8,
        stride: rgba.width.saturating_mul(4),
        premultiplied: false,
        interpretation: interpretation.to_string(),
    })
}

/// The dimensions a [`ResizeMode`] is planned against: the raster after orientation (when
/// the settings apply it) and after any explicit crop, exactly as [`process_frame`] does it.
///
/// Used by `preview` to decide whether its long-edge cap needs to do anything at all.
fn resize_input_geometry(
    source: &Raster,
    settings: &ExportSettings,
    orientation: Orientation,
) -> (u32, u32) {
    if let Some(rect) = settings.geometry.crop {
        return (rect.width, rect.height);
    }
    let swap = matches!(settings.geometry.orientation, OrientationPolicy::Apply)
        && orientation.swaps_dimensions();
    if swap {
        (source.height, source.width)
    } else {
        (source.width, source.height)
    }
}

/// Preview (approximate or exact). Artifact handles in the result are scratch-relative paths.
///
/// **Exact** means what the brief says it means: the full image is encoded with the export
/// settings, metadata is muxed in, *that artifact* is decoded again and the tiles come
/// from the decode. A separately encoded crop is never called exact, and a crop's byte
/// count is never extrapolated into an output size — it is reported as
/// [`ByteCount::Estimate`] with its basis.
pub fn preview(env: &mut Env<'_>, path: &Path, req: &PreviewRequest) -> DoResult<PreviewResult> {
    let started = std::time::Instant::now();
    let p = provider::resolve(&env.native_dir, &env.limits);
    let store = ProfileStore::new();
    let vips = env.vips()?;

    let format = sniff_format(path)?;
    let decoder = provider::require_decoder(p.as_ref(), format)?;
    let info = decoder.inspect(path, &env.limits)?;
    let (mut changes, errors, _warnings) =
        validate::evaluate(&info, &req.settings, &ProtectionMasks::default());
    validate::require_ok(&errors)?;

    let orientation = info.orientation.unwrap_or(Orientation::NORMAL);
    let cancel = env.cancel.clone();
    let decoded = decoder.decode(
        path,
        FrameSelection::Index(req.frame_index),
        &env.limits,
        &move || cancel.is_cancelled(),
    )?;
    let source = decoded.first()?.clone();

    let mut notes = Vec::new();
    let mut settings = req.settings.clone();

    // Approximate previews reduce the work explicitly and say so.
    if req.fidelity == PreviewFidelity::Approximate {
        if let Some(rect) = req.crop {
            settings.geometry.crop = Some(rect);
            notes.push(format!(
                "approximate: a {}×{} crop was encoded on its own; its byte count is not the output size",
                rect.width, rect.height
            ));
        }
        if let Some(edge) = req.max_edge {
            // `max_edge` is a **cap**, not a target. It used to be written straight into
            // `ResizeMode::LongEdge` with `allow_upscale = false`, which made
            // `plan_resize` refuse every source whose long edge was already under the cap
            // ("the requested size 1600×1200 is larger than the source 1024×768 and
            // upscaling is off"). Most of the fixture corpus is under 1600 px, so
            // *every* approximate preview of those files failed
            // (`docs/dev/handoffs.md` § "D2 → backend" 2). The field is documented as
            // "maximum long-edge pixels of the reduced encode", so an image already
            // inside it must be a no-op.
            //
            // The comparison is against the geometry the resize is actually planned
            // against — oriented, then cropped — and against the *user's own* resize
            // rather than the source, so a preview cap never enlarges a reduction the
            // user asked for and never discards one.
            let (gw, gh) = resize_input_geometry(&source, &settings, orientation);
            match geometry::plan_resize(
                &settings.geometry.resize,
                settings.geometry.rounding,
                settings.geometry.allow_upscale,
                gw,
                gh,
            ) {
                Ok(plan) => {
                    let planned = plan.target_width.max(plan.target_height);
                    if planned > edge {
                        settings.geometry.resize = ResizeMode::LongEdge { pixels: edge };
                        // `allow_upscale` is left exactly as the user set it. The cap is
                        // only applied when it is *below* the geometry the user's own
                        // settings would have produced, so `LongEdge { edge }` can only
                        // need upscaling if the user's plan already upscaled past it —
                        // in which case their flag is already on.
                        notes.push(format!(
                            "approximate: the image was reduced to {edge} px on the long edge before encoding"
                        ));
                    } else {
                        notes.push(format!(
                            "approximate: {planned} px on the long edge is already within the \
                             {edge} px preview cap, so no reduction was applied"
                        ));
                    }
                }
                Err(_) => {
                    // The settings' own resize cannot be planned. Leave it alone so
                    // `process_frame` reports the real reason, rather than masking a
                    // user's invalid resize behind a preview cap.
                }
            }
        }
        if req.crop.is_none() && req.max_edge.is_none() {
            notes.push(
                "approximate: the export settings were applied unchanged, but the byte count is still reported as an estimate"
                    .to_string(),
            );
        }
    }

    let processed = process_frame(
        vips,
        &store,
        &source,
        &settings,
        &ProtectionMasks::default(),
        orientation,
        &env.cancel,
    )?;
    for e in &processed.entries {
        if !changes.entries.iter().any(|x| x.summary == e.summary) {
            changes.entries.push(e.clone());
        }
    }
    changes.entries.sort_by_key(|e| e.category);

    // Encode with the export settings and mux metadata, then decode *that* artifact.
    let dest = settings.encode.format();
    let encoder = p.encoder_for(dest, None)?;
    let source_bundle = blobs_to_bundle(&decoded.metadata);
    let density = geometry::effective_density(info.density, &settings.geometry.density);
    let ctx = RewriteContext {
        dest_format: dest,
        out_width: processed.raster.width,
        out_height: processed.raster.height,
        orientation: processed.orientation_out,
        resolution: density.and_then(geometry::exif_resolution),
        geometry_changed: processed.geometry_changed,
    };
    let policy_out = do_metadata::policy::apply(&source_bundle, &settings.metadata.policy, &ctx)?;
    let blobs = bundle_to_blobs(&policy_out.bundle, processed.embed_icc.clone());
    let seq = RasterSequence {
        canvas_width: processed.raster.width,
        canvas_height: processed.raster.height,
        frames: vec![processed.raster.clone()],
        is_animation: false,
        loop_count: 0,
    };
    let input = EncodeInput {
        sequence: &seq,
        metadata: &blobs,
        density,
        orientation: processed.orientation_out.map(|o| Orientation(o as u8)),
        source_jpeg: decoded.source_jpeg.as_deref(),
        source_format: Some(info.format),
    };
    let cancel = env.cancel.clone();
    let encoded = encoder.encode(&input, &settings.encode, &move || cancel.is_cancelled())?;

    // Same construction as `export` (see `key_engines` / `key_frame`), so an exact preview's
    // key matches the export key for identical inputs and its artifact can be reused.
    let key = cachekey::cache_key(&cachekey::CacheKeyInputs {
        source_digest: &info.file_digest,
        settings: &req.settings,
        masks: &ProtectionMasks::default(),
        frame: key_frame(Some(req.frame_index), info.frames.len().max(1)),
        engines: &key_engines(vips, decoder.probe().id, encoder.as_ref()),
        profile_digests: &processed.profile_digests,
    });

    let artifact_name = format!(
        "preview.{}.{}.{}",
        req.request_id,
        &key[..16],
        dest.default_extension()
    );
    write_artifact(&env.scratch_dir, &artifact_name, &encoded.bytes)?;
    let artifact_path = env.scratch_dir.join(&artifact_name);

    // Decode the artifact we just wrote — the tiles must come from it, not from the
    // pre-encode buffer.
    let cancel = env.cancel.clone();
    let redecoded = decoder_for_output(p.as_ref(), dest)?.decode(
        &artifact_path,
        FrameSelection::Index(0),
        &env.limits,
        &move || cancel.is_cancelled(),
    )?;
    let output_raster = redecoded.first()?.clone();

    let display_settings = req.settings.color.clone();
    let out_display = do_color::to_display_srgb8(&store, &output_raster, &display_settings)?;
    let ref_display = do_color::to_display_srgb8(&store, &processed.raster, &display_settings)?;
    let orig_display = do_color::to_display_srgb8(&store, &source, &display_settings)?;
    notes.extend(out_display.warnings.iter().cloned());

    let prefix = format!("preview.{}.{}", req.request_id, &key[..16]);
    let output_display = write_display_buffer(
        &env.scratch_dir,
        &format!("{prefix}.output.rgba"),
        &out_display.raster,
        "srgb8-display",
    )?;
    let reference_display = write_display_buffer(
        &env.scratch_dir,
        &format!("{prefix}.reference.rgba"),
        &ref_display.raster,
        "srgb8-display",
    )?;
    let original_display = write_display_buffer(
        &env.scratch_dir,
        &format!("{prefix}.original.rgba"),
        &orig_display.raster,
        "srgb8-display",
    )?;

    let byte_count = match req.fidelity {
        PreviewFidelity::Exact => ByteCount::Exact {
            bytes: encoded.bytes.len() as u64,
        },
        PreviewFidelity::Approximate => ByteCount::Estimate {
            bytes: encoded.bytes.len() as u64,
            basis_note_index: 0,
        },
    };

    Ok(PreviewResult {
        request_id: req.request_id,
        item_id: req.item_id.clone(),
        fidelity: req.fidelity,
        cache_key: key,
        encoded_artifact: (req.fidelity == PreviewFidelity::Exact).then_some(artifact_name),
        byte_count,
        notes,
        output_display,
        reference_display,
        original_display,
        output_samples: None,
        // Source-referred sample inspection is not wired up here yet (see the "Known
        // gaps" note for workstream B in docs/dev/handoffs.md); `None` means "this
        // preview carried no source-referred buffer", never "the samples are zero".
        reference_samples: None,
        changes,
        elapsed_ms: started.elapsed().as_millis() as u64,
        sdr_rendering_of_hdr: out_display.sdr_rendering_of_hdr,
    })
}

fn decoder_for_output(
    p: &dyn CodecProvider,
    dest: Format,
) -> DoResult<Arc<dyn do_codecs::api::Decoder>> {
    provider::require_decoder(p, dest)
}

/// Thumbnail: decode, orient, reduce to `long_edge`, and hand back an sRGB8 RGBA buffer.
pub fn thumbnail(env: &mut Env<'_>, path: &Path, long_edge: u32) -> DoResult<ThumbnailOutput> {
    if long_edge == 0 {
        return Err(DoError::new(
            ErrorCode::ParameterOutOfRange,
            "a thumbnail needs a positive long edge",
        ));
    }
    let p = provider::resolve(&env.native_dir, &env.limits);
    let store = ProfileStore::new();
    let vips = env.vips()?;
    let format = sniff_format(path)?;
    let decoder = provider::require_decoder(p.as_ref(), format)?;
    let info = decoder.inspect(path, &env.limits)?;
    let cancel = env.cancel.clone();
    let decoded = decoder.decode(path, FrameSelection::Index(0), &env.limits, &move || {
        cancel.is_cancelled()
    })?;
    let raster = decoded.first()?.clone();
    let oriented =
        geometry::apply_orientation(&raster, info.orientation.unwrap_or(Orientation::NORMAL))?;
    let plan = geometry::plan_resize(
        &ResizeMode::LongEdge { pixels: long_edge },
        do_types::geometry::RoundingPolicy::Nearest,
        false,
        oriented.width,
        oriented.height,
    )
    .unwrap_or_else(|_| {
        geometry::plan_resize(
            &ResizeMode::None,
            do_types::geometry::RoundingPolicy::Nearest,
            false,
            oriented.width,
            oriented.height,
        )
        .expect("identity plan")
    });
    let reduced = resample::resize_raster(
        vips,
        &oriented,
        &plan,
        do_types::geometry::ResampleKernel::Lanczos3,
        true,
    )?;
    let display = do_color::to_display_srgb8(&store, &reduced, &Default::default())?;
    let rgba = do_color::ensure_rgba8(&display.raster)?;
    let Samples::U8(bytes) = &rgba.samples else {
        return Err(DoError::internal("display buffers are 8-bit"));
    };
    let name = format!(
        "thumb.{}.rgba",
        do_codecs::digest_hex(&info.file_digest.as_bytes()[..32])
    );
    let artifact = write_artifact(&env.scratch_dir, &name, bytes)?;
    Ok(ThumbnailOutput {
        artifact,
        width: rgba.width,
        height: rgba.height,
    })
}

/// Histograms for the three comparison references.
///
/// `decoded_output` is `None` for approximate previews, where no complete artifact exists.
pub fn histograms(
    source: &Raster,
    processed: &Raster,
    decoded_output: Option<&Raster>,
    display_referred: bool,
) -> (Histogram, Histogram, Option<Histogram>) {
    let label = if display_referred {
        "display-referred sRGB 8-bit"
    } else {
        "source-referred samples at their own precision and colour space"
    };
    (
        histogram::compute(
            source,
            HistogramStage::Source,
            histogram::DEFAULT_BINS,
            display_referred,
            label,
        ),
        histogram::compute(
            processed,
            HistogramStage::Processed,
            histogram::DEFAULT_BINS,
            display_referred,
            label,
        ),
        decoded_output.map(|r| {
            histogram::compute(
                r,
                HistogramStage::DecodedOutput,
                histogram::DEFAULT_BINS,
                display_referred,
                label,
            )
        }),
    )
}

/// Engines that determine an artifact's bytes, listed identically by `export` and `preview`
/// so their cache keys agree: libvips (geometry/colour), LittleCMS (transforms), the decoder,
/// and the encoder as probed *before* encoding. Sorted and deduplicated by `cache_key`.
///
/// # Why the decoder's slot carries an empty version, on purpose
///
/// The other three entries name a version because it changes the bytes: a different
/// libvips resamples differently, a different LittleCMS transforms differently, a different
/// encoder encodes differently. The **decoder** does not: it produces the same samples from
/// the same file, and its identity is already pinned by `source_digest`. Hashing its
/// version would invalidate every cached artifact on a routine dependency bump for no
/// change in output.
///
/// This empty string is therefore load-bearing and is **not** the defect
/// `docs/dev/handoffs.md` § "C → A" reported. That one was in the user-visible
/// [`ExportOutput::engines`] list, which now goes through [`decode_engine`]. Changing what
/// is hashed here would need `cachekey::CACHE_KEY_VERSION` bumped, invalidating every
/// journal row and every reusable preview artifact — see `cachekey.rs`.
fn key_engines(
    vips: &do_vips::Vips,
    decoded_by: EngineId,
    encoder: &dyn do_codecs::api::Encoder,
) -> Vec<(EngineId, String)> {
    let enc = encoder.probe();
    vec![
        (EngineId::Libvips, vips.version_string()),
        (EngineId::Lcms2, do_color::lcms_version()),
        (decoded_by, String::new()),
        (enc.id, enc.version),
    ]
}

/// The engine a decode actually ran on, **with its version**, for the report.
///
/// [`do_codecs::api::Decoded::decoded_by`] is an [`EngineId`] with no version attached, and
/// it is not always the id the adapter probes as: `decode_jpeg` probes as MozJPEG but
/// decodes through libvips' `jpegload`, `decode_tiff` and `decode_vips_optional` likewise,
/// and `decode_avif` falls back to `heifload` when `avifdec` is absent. So the adapter's own
/// probe is authoritative only when the two ids agree; otherwise the version is resolved
/// from the linked library or the crate that provides that engine.
///
/// Before integration pass I1 this slot was `String::new()`, which surfaced in
/// `ItemResult::engines` — a user-visible field — as `(Libvips, "")` next to
/// `(Libvips, "8.18.6")` for a JPEG export and `(PngCrate, "")` next to
/// `(PngCrate, "0.18.1")` for a PNG one. `do-scheduler`'s e2e test printed both as
/// `E2E FINDING:`. Nothing is fabricated here: every arm quotes something the build or the
/// loaded library reports.
fn decode_engine(
    vips: &do_vips::Vips,
    decoded_by: EngineId,
    decoder: &dyn do_codecs::api::Decoder,
) -> (EngineId, String) {
    let probed = decoder.probe();
    if probed.id == decoded_by && !probed.version.is_empty() {
        return (decoded_by, probed.version);
    }
    (decoded_by, engine_version(vips, decoded_by))
}

/// The version this build can report for `id`, without probing a helper process.
///
/// Every arm is a real measurement or a real build pin. The helper-backed engines
/// (`LibavifTools`, `LibheifHelper`, `Jpegli`) have no version an in-process call can read
/// — theirs comes from running the executable with `--version`, which the adapters do in
/// `probe()` — so when one of those is reached here (only possible if an adapter reported a
/// `decoded_by` that disagrees with its own probe) the string says where the gap is instead
/// of inventing a number.
fn engine_version(vips: &do_vips::Vips, id: EngineId) -> String {
    use do_codecs::crate_versions as cv;
    match id {
        EngineId::Libvips => vips.version_string(),
        EngineId::Lcms2 => do_color::lcms_version(),
        EngineId::Mozjpeg => do_codecs::ffi_mozjpeg::version(),
        EngineId::Jpegli => do_codecs::native_pins::jpegli_identity(),
        EngineId::Oxipng => cv::OXIPNG.to_string(),
        EngineId::Imagequant => cv::IMAGEQUANT.to_string(),
        EngineId::Libwebp => cv::LIBWEBP_SYS.to_string(),
        EngineId::Libjxl => do_codecs::ffi_jxl::decoder_version(),
        EngineId::JxlOxide => cv::JXL_OXIDE.to_string(),
        EngineId::ImageCrate => cv::IMAGE.to_string(),
        EngineId::PngCrate => cv::PNG.to_string(),
        EngineId::GifCrate => cv::GIF.to_string(),
        EngineId::Resvg => cv::RESVG.to_string(),
        EngineId::PsdCrate => cv::PSD.to_string(),
        EngineId::Builtin => env!("CARGO_PKG_VERSION").to_string(),
        EngineId::LibavifTools | EngineId::LibheifHelper => {
            "reported by the helper's --version, which this call cannot run".to_string()
        }
        EngineId::Ssimulacra2Tool | EngineId::ButteraugliTool => {
            "reported by do-metrics, which owns these tools".to_string()
        }
    }
}

/// Frame component of the cache key. A single-image source is always `Some(0)` whether the
/// caller passed `None` ("all frames") or `Some(0)`; multi-image sources keep the caller's
/// choice because "all frames" and "frame k" are genuinely different artifacts.
fn key_frame(requested: Option<u32>, frame_count: usize) -> Option<u32> {
    if frame_count <= 1 {
        Some(0)
    } else {
        requested
    }
}

#[cfg(test)]
mod tests;
