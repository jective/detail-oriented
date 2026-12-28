//! Preflight validation: the change summary, the loss-contract check and lock conflicts.
//!
//! Everything here is a **pure function of the inspection result and the settings** — no
//! decoding, no encoding, no file I/O — so the UI can show the user exactly what an export
//! will do before any destructive work starts, and so it is all directly testable.
//!
//! The three outputs are:
//!
//! * a [`ChangeSummary`] listing every category of change with an honest `lossy` flag and
//!   the *effective* contract (never silently downgraded — every downgrade carries a note);
//! * structured [`DoError`]s that block the export;
//! * warnings that do not block it.

use do_types::capability::SamplePrecision;
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::Format;
use do_types::geometry::{DensityChange, OrientationPolicy, ResizeMode};
use do_types::inspect::{AlphaMode, ImageInfo};
use do_types::metadata::MetadataPolicy;
use do_types::params::{AvifChroma, EncodeParams, JpegChroma, JxlMode};
use do_types::settings::{
    ChangeCategory, ChangeEntry, ChangeSummary, Denoise, ExportSettings, LossContract,
    MultiImagePolicy, ProtectionMasks,
};

/// How much alpha a destination *format* can represent (independent of any engine).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlphaCapability {
    /// A full alpha channel.
    Full,
    /// One fully transparent index only (GIF).
    Binary,
    /// No transparency at all.
    None,
}

/// Alpha capability of a destination format, from the format specifications.
pub fn format_alpha(f: Format) -> AlphaCapability {
    match f {
        Format::Png
        | Format::Apng
        | Format::Webp
        | Format::Avif
        | Format::Jxl
        | Format::Tiff
        | Format::Heif
        | Format::Bmp
        | Format::Ico
        | Format::Qoi
        | Format::Exr
        | Format::Jp2 => AlphaCapability::Full,
        Format::Gif => AlphaCapability::Binary,
        Format::Jpeg
        | Format::Pnm
        | Format::Tga
        | Format::Svg
        | Format::Psd
        | Format::CameraRaw => AlphaCapability::None,
    }
}

/// Whether a destination format can store more than one image, and of which kind.
pub fn format_multi_image(f: Format) -> (bool, bool) {
    // (animation, pages)
    match f {
        Format::Gif | Format::Apng | Format::Webp | Format::Avif | Format::Jxl | Format::Heif => {
            (true, false)
        }
        Format::Tiff => (false, true),
        Format::Ico => (false, true),
        _ => (false, false),
    }
}

/// The highest sample precision a destination format carries **in this build**.
pub fn format_max_precision(f: Format) -> SamplePrecision {
    match f {
        // 12-bit JPEG is not exposed by this build's encoders.
        Format::Jpeg => SamplePrecision::Int8,
        Format::Png | Format::Apng | Format::Pnm => SamplePrecision::Int16,
        Format::Webp | Format::Gif | Format::Bmp | Format::Ico | Format::Qoi | Format::Tga => {
            SamplePrecision::Int8
        }
        Format::Avif | Format::Heif => SamplePrecision::Int12,
        Format::Jxl | Format::Tiff | Format::Exr => SamplePrecision::Float32,
        Format::Jp2 => SamplePrecision::Int16,
        Format::Svg | Format::Psd | Format::CameraRaw => SamplePrecision::Int8,
    }
}

fn precision_rank(p: SamplePrecision) -> u8 {
    match p {
        SamplePrecision::Int1 => 1,
        SamplePrecision::Int2 => 2,
        SamplePrecision::Int4 => 3,
        SamplePrecision::Int8 => 4,
        SamplePrecision::Int10 => 5,
        SamplePrecision::Int12 => 6,
        SamplePrecision::Int16 => 7,
        SamplePrecision::Float16 => 8,
        SamplePrecision::Int32 => 9,
        SamplePrecision::Float32 => 10,
    }
}

fn chroma_label_jpeg(c: JpegChroma) -> &'static str {
    match c {
        JpegChroma::Yuv444 => "4:4:4",
        JpegChroma::Yuv422 => "4:2:2",
        JpegChroma::Yuv420 => "4:2:0",
        JpegChroma::Yuv440 => "4:4:0",
    }
}

fn chroma_label_avif(c: AvifChroma) -> &'static str {
    match c {
        AvifChroma::Yuv444 => "4:4:4",
        AvifChroma::Yuv422 => "4:2:2",
        AvifChroma::Yuv420 => "4:2:0",
        AvifChroma::Yuv400 => "monochrome (4:0:0)",
    }
}

/// True when the encode parameters subsample chroma (and so discard chroma detail).
fn subsamples_chroma(p: &EncodeParams) -> Option<String> {
    match p {
        EncodeParams::Jpeg(j) if !j.grayscale && j.chroma != JpegChroma::Yuv444 => Some(format!(
            "{} chroma subsampling",
            chroma_label_jpeg(j.chroma)
        )),
        EncodeParams::Avif(a)
            if !a.lossless && !matches!(a.chroma, AvifChroma::Yuv444 | AvifChroma::Yuv400) =>
        {
            Some(format!(
                "{} chroma subsampling",
                chroma_label_avif(a.chroma)
            ))
        }
        EncodeParams::Heif(h) if !h.lossless && h.chroma != AvifChroma::Yuv444 => Some(format!(
            "{} chroma subsampling",
            chroma_label_avif(h.chroma)
        )),
        // Lossy WebP is always 4:2:0; the format offers no selector.
        EncodeParams::Webp(w) if !w.lossless => {
            Some("4:2:0 chroma subsampling (lossy WebP is always 4:2:0)".to_string())
        }
        _ => None,
    }
}

/// A short description of the quantisation the encoder will apply, when it is lossy.
fn quantization_note(p: &EncodeParams) -> Option<String> {
    match p {
        EncodeParams::Jpeg(j) => {
            if j.lossless_transform.is_some() {
                None
            } else {
                Some(format!("JPEG re-encode at {:?}", j.quality))
            }
        }
        EncodeParams::Webp(w) => {
            if w.lossless && w.near_lossless == 100 {
                None
            } else if w.lossless {
                Some(format!("near-lossless level {}", w.near_lossless))
            } else {
                Some(format!("lossy WebP quality {}", w.quality))
            }
        }
        EncodeParams::Avif(a) => (!a.lossless).then(|| format!("AVIF quality {}", a.quality)),
        EncodeParams::Heif(h) => (!h.lossless).then(|| format!("HEIF quality {}", h.quality)),
        EncodeParams::Jxl(j) => match j.mode {
            JxlMode::Lossless | JxlMode::JpegReconstruction => None,
            _ => Some(format!("JPEG XL Butteraugli distance {}", j.distance)),
        },
        EncodeParams::Tiff(t) => match t.compression {
            do_types::params::TiffCompression::Jpeg | do_types::params::TiffCompression::Webp => {
                Some(format!("TIFF lossy compression at quality {}", t.quality))
            }
            _ => None,
        },
        EncodeParams::Gif(_) => None, // reported as a palette change instead
        _ => None,
    }
}

/// The palette reduction the parameters request, if any.
fn palette_note(p: &EncodeParams) -> Option<String> {
    match p {
        EncodeParams::Png(png) => png
            .palette
            .as_ref()
            .map(|q| format!("palette quantisation to at most {} colours", q.max_colors)),
        EncodeParams::Apng(a) => a
            .png
            .palette
            .as_ref()
            .map(|q| format!("palette quantisation to at most {} colours", q.max_colors)),
        EncodeParams::Gif(g) => Some(format!(
            "GIF palette of at most {} colours ({} bpp)",
            g.palette.max_colors, g.bit_depth
        )),
        _ => None,
    }
}

fn geometry_changes(info: &ImageInfo, settings: &ExportSettings, out: &mut Vec<ChangeEntry>) {
    let g = &settings.geometry;
    let orientation = info
        .orientation
        .unwrap_or(do_types::geometry::Orientation::NORMAL);

    if g.orientation == OrientationPolicy::Apply && orientation.0 != 1 {
        out.push(ChangeEntry {
            category: ChangeCategory::Geometry,
            summary: format!(
                "EXIF orientation {} applied to the pixels; the tag is rewritten to 1",
                orientation.0
            ),
            lossy: false,
        });
    }
    if g.orientation == OrientationPolicy::PreserveTag && orientation.0 != 1 {
        out.push(ChangeEntry {
            category: ChangeCategory::Geometry,
            summary: format!(
                "pixels stored as-is with EXIF orientation {} preserved",
                orientation.0
            ),
            lossy: false,
        });
    }

    let (ow, oh) = if g.orientation == OrientationPolicy::Apply {
        crate::geometry::oriented_dims(info.width, info.height, orientation)
    } else {
        (info.width, info.height)
    };

    let (cw, ch) = match g.crop {
        Some(c) => {
            out.push(ChangeEntry {
                category: ChangeCategory::Geometry,
                summary: format!("crop to {}×{} at ({}, {})", c.width, c.height, c.x, c.y),
                lossy: true,
            });
            (c.width, c.height)
        }
        None => (ow, oh),
    };

    if !matches!(g.resize, ResizeMode::None) {
        if let Ok(plan) = crate::geometry::plan_resize(&g.resize, g.rounding, true, cw, ch) {
            if !plan.identity {
                out.push(ChangeEntry {
                    category: ChangeCategory::Geometry,
                    summary: format!(
                        "{cw}×{ch} → {}×{} ({}{})",
                        plan.target_width,
                        plan.target_height,
                        crate::resample::kernel_label(g.kernel),
                        if settings.color.linear_light_resampling {
                            ", linear light"
                        } else {
                            ""
                        }
                    ),
                    lossy: true,
                });
            }
            if let Some(c) = plan.crop_after {
                out.push(ChangeEntry {
                    category: ChangeCategory::Geometry,
                    summary: format!(
                        "fill-and-crop trims to {}×{} at ({}, {})",
                        c.width, c.height, c.x, c.y
                    ),
                    lossy: true,
                });
            }
        }
    }

    match &g.density {
        DensityChange::Preserve => {}
        DensityChange::Remove => out.push(ChangeEntry {
            category: ChangeCategory::Geometry,
            summary: "density metadata removed (pixels unchanged)".to_string(),
            lossy: false,
        }),
        DensityChange::Set { x, y, unit } => out.push(ChangeEntry {
            category: ChangeCategory::Geometry,
            summary: format!(
                "density set to {x}×{y} {:?} (metadata only — pixel dimensions unchanged)",
                unit
            ),
            lossy: false,
        }),
    }
}

/// The pixel-altering operations a sample-preservation contract or lock forbids.
fn sample_altering_operations(info: &ImageInfo, settings: &ExportSettings) -> Vec<String> {
    let mut v = Vec::new();
    let g = &settings.geometry;
    if !matches!(g.resize, ResizeMode::None) {
        let orientation = info
            .orientation
            .unwrap_or(do_types::geometry::Orientation::NORMAL);
        let (ow, oh) = if g.orientation == OrientationPolicy::Apply {
            crate::geometry::oriented_dims(info.width, info.height, orientation)
        } else {
            (info.width, info.height)
        };
        let (cw, ch) = g.crop.map(|c| (c.width, c.height)).unwrap_or((ow, oh));
        if crate::geometry::plan_resize(&g.resize, g.rounding, true, cw, ch)
            .map(|p| !p.identity)
            .unwrap_or(true)
        {
            v.push("resizing".to_string());
        }
    }
    if !matches!(settings.preprocess.denoise, Denoise::Off) {
        v.push("denoising".to_string());
    }
    if settings.preprocess.sharpen.is_some() {
        v.push("sharpening".to_string());
    }
    if palette_note(&settings.encode).is_some() {
        v.push("palette reduction".to_string());
    }
    if subsamples_chroma(&settings.encode).is_some() {
        v.push("lossy chroma conversion".to_string());
    }
    if matches!(
        settings.color.icc,
        do_types::color::IccAction::Convert { .. }
    ) {
        v.push("gamut conversion".to_string());
    }
    if settings.flatten_rgb.is_some() && info.alpha != AlphaMode::None {
        v.push("alpha flattening".to_string());
    }
    let dest_max = format_max_precision(settings.encode.format());
    if precision_rank(dest_max) < precision_rank(info.precision) {
        v.push(format!(
            "precision reduction ({:?} → {:?})",
            info.precision, dest_max
        ));
    }
    if !settings.encode.claims_lossless() {
        v.push("lossy encoding".to_string());
    }
    v
}

/// Run the full preflight.
///
/// `masks` participate only in the warnings — a protection mask with nothing to protect
/// against (preprocessing off) is worth telling the user about.
pub fn evaluate(
    info: &ImageInfo,
    settings: &ExportSettings,
    masks: &ProtectionMasks,
) -> (ChangeSummary, Vec<DoError>, Vec<String>) {
    let mut entries: Vec<ChangeEntry> = Vec::new();
    let mut errors: Vec<DoError> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let dest = settings.encode.format();

    geometry_changes(info, settings, &mut entries);

    if let Some(c) = subsamples_chroma(&settings.encode) {
        entries.push(ChangeEntry {
            category: ChangeCategory::Chroma,
            summary: c,
            lossy: true,
        });
    }
    if let Some(q) = quantization_note(&settings.encode) {
        entries.push(ChangeEntry {
            category: ChangeCategory::Quantization,
            summary: q,
            lossy: true,
        });
    }
    if let Some(p) = palette_note(&settings.encode) {
        entries.push(ChangeEntry {
            category: ChangeCategory::Palette,
            summary: p,
            lossy: true,
        });
    }

    match &settings.preprocess.denoise {
        Denoise::Off => {}
        Denoise::Bilateral(p) => {
            if let Err(e) = crate::preprocess::validate_denoise(&settings.preprocess.denoise) {
                errors.push(e);
            }
            entries.push(ChangeEntry {
                category: ChangeCategory::Denoise,
                summary: format!(
                    "bilateral denoise (sigma_spatial {} px, sigma_range {})",
                    p.sigma_spatial, p.sigma_range
                ),
                lossy: true,
            });
        }
        Denoise::NlMeans(p) => {
            if let Err(e) = crate::preprocess::validate_denoise(&settings.preprocess.denoise) {
                errors.push(e);
            }
            entries.push(ChangeEntry {
                category: ChangeCategory::Denoise,
                summary: format!(
                    "non-local-means denoise (strength {}, patch {}, search {})",
                    p.strength, p.patch_size, p.search_window
                ),
                lossy: true,
            });
        }
    }
    if let Some(s) = &settings.preprocess.sharpen {
        if let Err(e) = crate::preprocess::validate_sharpen(s) {
            errors.push(e);
        }
        entries.push(ChangeEntry {
            category: ChangeCategory::Sharpening,
            summary: format!(
                "unsharp mask (amount {}, radius {} px, threshold {})",
                s.amount, s.radius, s.threshold
            ),
            lossy: true,
        });
    }

    // Precision.
    let dest_max = format_max_precision(dest);
    if precision_rank(dest_max) < precision_rank(info.precision) {
        entries.push(ChangeEntry {
            category: ChangeCategory::BitDepth,
            summary: format!(
                "{:?} samples reduced to {:?} — the highest {} carries in this build",
                info.precision,
                dest_max,
                dest.display_name()
            ),
            lossy: true,
        });
    }

    // Colour.
    match &settings.color.icc {
        do_types::color::IccAction::Preserve => {}
        do_types::color::IccAction::Assign { .. } => entries.push(ChangeEntry {
            category: ChangeCategory::Gamut,
            summary: "profile assigned (interpretation changes, samples do not)".to_string(),
            lossy: false,
        }),
        do_types::color::IccAction::Embed { .. } => entries.push(ChangeEntry {
            category: ChangeCategory::Gamut,
            summary: "implied colour space embedded as an ICC profile (samples unchanged)"
                .to_string(),
            lossy: false,
        }),
        do_types::color::IccAction::Strip => entries.push(ChangeEntry {
            category: ChangeCategory::Gamut,
            summary: "ICC profile removed; samples unchanged, output becomes untagged".to_string(),
            lossy: false,
        }),
        do_types::color::IccAction::Convert {
            intent,
            black_point_compensation,
            embed,
            ..
        } => {
            entries.push(ChangeEntry {
                category: ChangeCategory::Gamut,
                summary: format!(
                    "colour converted ({:?}{})",
                    intent,
                    if *black_point_compensation {
                        ", black point compensation"
                    } else {
                        ""
                    }
                ),
                lossy: true,
            });
            if !embed {
                warnings.push(
                    "the destination profile is not embedded: the converted samples will be read as untagged data"
                        .to_string(),
                );
            }
        }
    }

    if info.icc.is_some()
        && !do_metadata::destination_supports(dest)
            .contains(&do_types::capability::MetadataKind::Icc)
    {
        warnings.push(format!(
            "{} cannot carry an embedded ICC profile; the output will be untagged",
            dest.display_name()
        ));
    }

    // HDR.
    if info.hdr_signaled {
        match &settings.color.hdr {
            do_types::color::HdrPolicy::PreserveOrFail => {
                let hdr_capable = matches!(
                    dest,
                    Format::Avif
                        | Format::Jxl
                        | Format::Heif
                        | Format::Png
                        | Format::Tiff
                        | Format::Exr
                );
                if !hdr_capable {
                    errors.push(
                        DoError::new(
                            ErrorCode::UnsupportedVariant,
                            format!(
                                "the source carries HDR signalling but {} cannot preserve it",
                                dest.display_name()
                            ),
                        )
                        .with_suggestion(
                            "Choose AVIF, JPEG XL, HEIF, PNG or TIFF, or select an explicit tone-mapping operator",
                        ),
                    );
                }
            }
            do_types::color::HdrPolicy::ToneMap {
                operator,
                target_nits,
            } => entries.push(ChangeEntry {
                category: ChangeCategory::Gamut,
                summary: format!(
                    "HDR tone-mapped to SDR with the {:?} operator at {target_nits} nits",
                    operator
                ),
                lossy: true,
            }),
        }
    }

    // Alpha.
    let has_alpha = info.alpha != AlphaMode::None;
    if has_alpha {
        match format_alpha(dest) {
            AlphaCapability::Full => {}
            AlphaCapability::Binary => entries.push(ChangeEntry {
                category: ChangeCategory::Alpha,
                summary: format!(
                    "{} stores one fully transparent index only; partial alpha is thresholded",
                    dest.display_name()
                ),
                lossy: true,
            }),
            AlphaCapability::None => match settings.flatten_rgb {
                Some(rgb) => entries.push(ChangeEntry {
                    category: ChangeCategory::Alpha,
                    summary: format!(
                        "alpha flattened onto sRGB #{:02X}{:02X}{:02X} ({} has no alpha channel)",
                        rgb[0],
                        rgb[1],
                        rgb[2],
                        dest.display_name()
                    ),
                    lossy: true,
                }),
                None => errors.push(
                    DoError::new(
                        ErrorCode::IncompatibleParameters,
                        format!(
                            "the source has an alpha channel but {} cannot store one",
                            dest.display_name()
                        ),
                    )
                    .with_suggestion(
                        "Choose a destination with alpha, or set a flattening background colour",
                    ),
                ),
            },
        }
    }
    if info.alpha == AlphaMode::Unknown {
        warnings.push(
            "the source does not declare whether its alpha is premultiplied; it is treated as straight alpha"
                .to_string(),
        );
    }

    // Frames / pages.
    let frame_count = info.frames.len() as u32;
    if frame_count > 1 {
        let (anim, pages) = format_multi_image(dest);
        let can_hold = if info.is_animation { anim } else { pages };
        match settings.multi_image.policy {
            MultiImagePolicy::PreserveAll => {
                if can_hold {
                    entries.push(ChangeEntry {
                        category: ChangeCategory::Frames,
                        summary: format!(
                            "all {frame_count} {} preserved",
                            if info.is_animation { "frames" } else { "pages" }
                        ),
                        lossy: false,
                    });
                } else {
                    errors.push(
                        DoError::new(
                            ErrorCode::IncompatibleParameters,
                            format!(
                                "the source has {frame_count} {} and {} cannot store more than one",
                                if info.is_animation { "frames" } else { "pages" },
                                dest.display_name()
                            ),
                        )
                        .with_suggestion(
                            "Select one index explicitly, export each as a separate file, or pick a multi-image destination",
                        ),
                    );
                }
            }
            MultiImagePolicy::SelectIndex => {
                let i = settings.multi_image.index;
                if i >= frame_count {
                    errors.push(DoError::new(
                        ErrorCode::ParameterOutOfRange,
                        format!("index {i} is outside 0..{frame_count}"),
                    ));
                } else {
                    entries.push(ChangeEntry {
                        category: ChangeCategory::Frames,
                        summary: format!(
                            "index {i} of {frame_count} exported; the other {} discarded",
                            frame_count - 1
                        ),
                        lossy: true,
                    });
                }
            }
            MultiImagePolicy::SeparateFiles => entries.push(ChangeEntry {
                category: ChangeCategory::Frames,
                summary: format!("{frame_count} separate output files"),
                lossy: false,
            }),
        }
    }

    // Metadata.
    let policy_label = do_metadata::keep_groups(&settings.metadata.policy);
    if !matches!(settings.metadata.policy, MetadataPolicy::PreserveCompatible) {
        let dropped = policy_label.dropped_groups();
        entries.push(ChangeEntry {
            category: ChangeCategory::Metadata,
            summary: format!(
                "{} metadata policy: {} group(s) removed",
                policy_label.policy_name,
                dropped.len()
            ),
            lossy: false,
        });
    }
    for kind in info.metadata.iter().map(|m| m.kind) {
        if !do_metadata::destination_supports(dest).contains(&kind) {
            entries.push(ChangeEntry {
                category: ChangeCategory::Metadata,
                summary: format!(
                    "{} dropped: {} cannot carry it",
                    do_metadata::kind_name(kind),
                    dest.display_name()
                ),
                lossy: false,
            });
        }
    }

    // ---- locks -------------------------------------------------------------------
    let altering = sample_altering_operations(info, settings);
    if settings.locks.samples && !altering.is_empty() {
        errors.push(
            DoError::new(
                ErrorCode::IncompatibleParameters,
                format!(
                    "the sample-preservation lock conflicts with: {}",
                    altering.join(", ")
                ),
            )
            .with_detail(
                "A locked sample set cannot survive any operation that rewrites sample values.",
            )
            .with_suggestion(
                "Unlock samples, or remove the listed operations and choose a lossless destination",
            ),
        );
    }
    if settings.locks.alpha {
        if settings.flatten_rgb.is_some() && has_alpha {
            errors.push(DoError::new(
                ErrorCode::IncompatibleParameters,
                "the alpha lock conflicts with alpha flattening",
            ));
        }
        if has_alpha && format_alpha(dest) != AlphaCapability::Full {
            errors.push(
                DoError::new(
                    ErrorCode::IncompatibleParameters,
                    format!(
                        "the alpha lock conflicts with the destination: {} cannot store a full alpha channel",
                        dest.display_name()
                    ),
                )
                .with_suggestion("Choose PNG, WebP, AVIF, JPEG XL, TIFF or QOI"),
            );
        }
    }
    if settings.locks.metadata
        && !matches!(settings.metadata.policy, MetadataPolicy::PreserveCompatible)
    {
        errors.push(
            DoError::new(
                ErrorCode::IncompatibleParameters,
                "the metadata lock requires the preserve-compatible policy",
            )
            .with_suggestion("Unlock metadata, or switch the policy back to preserve-compatible"),
        );
    }
    if settings.locks.geometry {
        let mut geo = Vec::new();
        if settings.geometry.crop.is_some() {
            geo.push("crop");
        }
        if !matches!(settings.geometry.resize, ResizeMode::None) {
            geo.push("resize");
        }
        if settings.geometry.orientation == OrientationPolicy::Apply
            && info.orientation.map(|o| o.0 != 1).unwrap_or(false)
        {
            geo.push("orientation change");
        }
        if !geo.is_empty() {
            errors.push(DoError::new(
                ErrorCode::IncompatibleParameters,
                format!("the geometry lock conflicts with: {}", geo.join(", ")),
            ));
        }
    }

    // ---- contracts ---------------------------------------------------------------
    let mut effective = settings.contract;
    match settings.contract {
        LossContract::OriginalPreservation => {
            let mut reasons = Vec::new();
            if dest != info.format {
                reasons.push(format!(
                    "the destination is {} but the source is {}",
                    dest.display_name(),
                    info.format.display_name()
                ));
            }
            reasons.extend(altering.iter().cloned());
            if !matches!(settings.metadata.policy, MetadataPolicy::PreserveCompatible) {
                reasons.push("a metadata policy that removes fields".to_string());
            }
            if settings.geometry.crop.is_some() {
                reasons.push("cropping".to_string());
            }
            if settings.geometry.orientation == OrientationPolicy::Apply
                && info.orientation.map(|o| o.0 != 1).unwrap_or(false)
            {
                reasons.push("applying the EXIF orientation to the pixels".to_string());
            }
            if !reasons.is_empty() {
                errors.push(
                    DoError::new(
                        ErrorCode::IncompatibleParameters,
                        format!(
                            "original-file preservation means copying the source byte for byte, which is incompatible with: {}",
                            reasons.join(", ")
                        ),
                    )
                    .with_suggestion(
                        "Use \"decoded-sample lossless\" if the pixels must survive but the container may change, or clear the listed operations",
                    ),
                );
            }
        }
        LossContract::ReversibleJpegStorage => {
            if info.format != Format::Jpeg {
                errors.push(DoError::new(
                    ErrorCode::IncompatibleParameters,
                    format!(
                        "reversible JPEG storage needs a JPEG source; this is {}",
                        info.format.display_name()
                    ),
                ));
            } else if !info.jxl_reconstruction_eligible {
                errors.push(
                    DoError::new(
                        ErrorCode::UnsupportedVariant,
                        "this JPEG is not eligible for reversible JPEG XL reconstruction",
                    )
                    .with_detail(
                        "Arithmetic-coded and 12-bit JPEGs cannot be reconstructed by libjxl.",
                    )
                    .with_suggestion("Use decoded-sample lossless JPEG XL instead"),
                );
            }
            if dest != Format::Jxl {
                errors.push(
                    DoError::new(
                        ErrorCode::IncompatibleParameters,
                        format!(
                            "reversible JPEG storage writes JPEG XL; the destination is {}",
                            dest.display_name()
                        ),
                    )
                    .with_suggestion("Choose JPEG XL as the destination"),
                );
            } else if !matches!(&settings.encode, EncodeParams::Jxl(j) if j.mode == JxlMode::JpegReconstruction)
            {
                errors.push(
                    DoError::new(
                        ErrorCode::IncompatibleParameters,
                        "reversible JPEG storage requires the JPEG-reconstruction JPEG XL mode",
                    )
                    .with_suggestion("Set the JPEG XL mode to \"JPEG reconstruction\""),
                );
            }
            if !altering.is_empty() {
                errors.push(DoError::new(
                    ErrorCode::IncompatibleParameters,
                    format!(
                        "reversible JPEG storage cannot alter the image; conflicting: {}",
                        altering.join(", ")
                    ),
                ));
            }
        }
        LossContract::DecodedSampleLossless => {
            if !altering.is_empty() {
                errors.push(
                    DoError::new(
                        ErrorCode::IncompatibleParameters,
                        format!(
                            "decoded-sample losslessness is incompatible with: {}",
                            altering.join(", ")
                        ),
                    )
                    .with_detail(
                        "Sample losslessness is verified numerically at source precision after the export; an operation that rewrites samples cannot pass it.",
                    )
                    .with_suggestion(
                        "Remove the listed operations, or choose \"appearance optimisation\" and accept the change summary",
                    ),
                );
            }
            // The hidden-RGB caveats the brief calls out explicitly.
            if has_alpha {
                match &settings.encode {
                    EncodeParams::Webp(w) if !w.exact => errors.push(
                        DoError::new(
                            ErrorCode::IncompatibleParameters,
                            "lossless WebP discards RGB under fully transparent pixels unless \"exact\" is on",
                        )
                        .with_suggestion("Turn on the WebP \"exact\" option"),
                    ),
                    EncodeParams::Png(p)
                        if p.transparent_pixels
                            != do_types::params::TransparentPixelPolicy::Preserve =>
                    {
                        errors.push(
                            DoError::new(
                                ErrorCode::IncompatibleParameters,
                                "the PNG transparent-pixel policy allows hidden RGB to be altered, which breaks sample losslessness",
                            )
                            .with_suggestion("Set the transparent-pixel policy to \"preserve\""),
                        )
                    }
                    _ => {}
                }
            }
            if let EncodeParams::Avif(a) = &settings.encode {
                if a.lossless {
                    notes.push(
                        "AVIF \"lossless\" is verified end to end after encoding: a lossless AV1 quantiser alone is not an exact RGB round trip"
                            .to_string(),
                    );
                }
            }
        }
        LossContract::AppearanceOptimization | LossContract::VisuallySimilarLossy => {}
    }

    if !errors.is_empty() && settings.contract != LossContract::VisuallySimilarLossy {
        // The contract is not silently downgraded — the errors block the export — but the
        // summary records what the settings would actually deliver.
        effective = if entries.iter().any(|e| e.lossy) {
            LossContract::VisuallySimilarLossy
        } else {
            LossContract::AppearanceOptimization
        };
        notes.push(format!(
            "the requested contract ({:?}) cannot be honoured with these settings; the summary shows what they would deliver ({:?})",
            settings.contract, effective
        ));
    }

    // ---- warnings ----------------------------------------------------------------
    if !masks.regions.is_empty()
        && matches!(settings.preprocess.denoise, Denoise::Off)
        && settings.preprocess.sharpen.is_none()
    {
        warnings.push(
            "protection masks are defined but no preprocessing is enabled; masks only affect denoise and sharpen, never the encoder's quantisation"
                .to_string(),
        );
    }
    if settings.encode.claims_lossless()
        && matches!(settings.contract, LossContract::VisuallySimilarLossy)
    {
        warnings.push(
            "these encoder settings claim a lossless encode; the result is still verified numerically before it is reported as lossless"
                .to_string(),
        );
    }
    if info.warnings.iter().any(|w| w.contains("ICC")) {
        warnings.extend(info.warnings.iter().filter(|w| w.contains("ICC")).cloned());
    }
    if settings.color.linear_light_resampling
        && matches!(settings.geometry.resize, ResizeMode::None)
    {
        warnings.push(
            "linear-light resampling is on but no resize is requested; it has no effect"
                .to_string(),
        );
    }

    entries.sort_by_key(|e| e.category);
    (
        ChangeSummary {
            entries,
            effective_contract: effective,
            contract_notes: notes,
        },
        errors,
        warnings,
    )
}

/// Convenience wrapper that turns the first blocking error into a `Result`.
pub fn require_ok(errors: &[DoError]) -> DoResult<()> {
    match errors.first() {
        Some(e) => Err(e.clone()),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_types::capability::PixelModel;
    use do_types::color::{IccAction, ProfileRef, RenderingIntent};
    use do_types::geometry::Orientation;
    use do_types::inspect::FrameInfo;
    use do_types::params::{JpegParams, PngParams, WebpParams};
    use do_types::settings::{Locks, UnsharpMask};

    fn info(format: Format) -> ImageInfo {
        ImageInfo {
            format,
            variant: "test".into(),
            inspected_by: do_types::EngineId::Builtin,
            width: 800,
            height: 600,
            orientation: None,
            density: None,
            pixel_model: PixelModel::Rgb,
            channels: 3,
            precision: SamplePrecision::Int8,
            alpha: AlphaMode::None,
            icc: None,
            cicp: None,
            chroma: None,
            progressive: false,
            frames: vec![FrameInfo {
                index: 0,
                width: 800,
                height: 600,
                x: 0,
                y: 0,
                duration_ms: None,
                disposal: None,
                blend: None,
            }],
            is_animation: false,
            loop_count: None,
            layers: None,
            hdr_signaled: false,
            file_size: 1234,
            file_digest: "0".repeat(64),
            metadata: vec![],
            jxl_reconstruction_eligible: false,
            warnings: vec![],
        }
    }

    fn png_settings() -> ExportSettings {
        ExportSettings {
            encode: EncodeParams::Png(PngParams::default()),
            ..Default::default()
        }
    }

    #[test]
    fn a_plain_png_copy_reports_no_lossy_change() {
        let (summary, errors, _) =
            evaluate(&info(Format::Png), &png_settings(), &Default::default());
        assert!(errors.is_empty(), "{errors:?}");
        assert!(
            !summary.entries.iter().any(|e| e.lossy),
            "{:?}",
            summary.entries
        );
    }

    #[test]
    fn sample_lock_rejects_resizing_and_names_it() {
        let mut s = png_settings();
        s.locks = Locks {
            samples: true,
            ..Default::default()
        };
        s.geometry.resize = ResizeMode::Percent { percent: 50.0 };
        let (_, errors, _) = evaluate(&info(Format::Png), &s, &Default::default());
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].message.contains("resizing"),
            "{}",
            errors[0].message
        );
    }

    #[test]
    fn sample_lock_rejects_each_forbidden_operation() {
        let base = info(Format::Png);
        let cases: Vec<(&str, ExportSettings)> = vec![
            ("denoising", {
                let mut s = png_settings();
                s.locks.samples = true;
                s.preprocess.denoise = Denoise::Bilateral(do_types::settings::BilateralDenoise {
                    sigma_spatial: 2.0,
                    sigma_range: 0.1,
                    luma: true,
                    chroma: false,
                });
                s
            }),
            ("sharpening", {
                let mut s = png_settings();
                s.locks.samples = true;
                s.preprocess.sharpen = Some(UnsharpMask {
                    amount: 1.0,
                    radius: 1.0,
                    threshold: 0.0,
                    luma_only: true,
                });
                s
            }),
            ("palette reduction", {
                let mut s = png_settings();
                s.locks.samples = true;
                if let EncodeParams::Png(p) = &mut s.encode {
                    p.palette = Some(Default::default());
                }
                s
            }),
            ("gamut conversion", {
                let mut s = png_settings();
                s.locks.samples = true;
                s.color.icc = IccAction::Convert {
                    profile: ProfileRef::Builtin {
                        profile: do_types::color::BuiltinProfile::DisplayP3,
                    },
                    intent: RenderingIntent::RelativeColorimetric,
                    black_point_compensation: true,
                    embed: true,
                };
                s
            }),
            ("lossy chroma conversion", {
                let mut s = png_settings();
                s.locks.samples = true;
                s.encode = EncodeParams::Jpeg(JpegParams::default());
                s
            }),
        ];
        for (needle, s) in cases {
            let (_, errors, _) = evaluate(&base, &s, &Default::default());
            assert!(
                errors.iter().any(|e| e.message.contains(needle)),
                "expected {needle} to be named; got {errors:?}"
            );
        }
    }

    #[test]
    fn precision_reduction_is_reported_for_16_bit_into_jpeg() {
        let mut i = info(Format::Png);
        i.precision = SamplePrecision::Int16;
        let s = ExportSettings {
            encode: EncodeParams::Jpeg(JpegParams::default()),
            ..Default::default()
        };
        let (summary, _, _) = evaluate(&i, &s, &Default::default());
        assert!(summary
            .entries
            .iter()
            .any(|e| e.category == ChangeCategory::BitDepth && e.lossy));
    }

    #[test]
    fn alpha_into_jpeg_fails_unless_a_background_is_chosen() {
        let mut i = info(Format::Png);
        i.alpha = AlphaMode::Straight;
        i.channels = 4;
        let mut s = ExportSettings {
            encode: EncodeParams::Jpeg(JpegParams::default()),
            ..Default::default()
        };
        let (_, errors, _) = evaluate(&i, &s, &Default::default());
        assert!(errors.iter().any(|e| e.message.contains("alpha channel")));

        s.flatten_rgb = Some([255, 255, 255]);
        let (summary, errors, _) = evaluate(&i, &s, &Default::default());
        assert!(errors.is_empty(), "{errors:?}");
        assert!(summary
            .entries
            .iter()
            .any(|e| e.category == ChangeCategory::Alpha && e.lossy));
    }

    #[test]
    fn lossless_webp_needs_exact_for_hidden_rgb() {
        let mut i = info(Format::Png);
        i.alpha = AlphaMode::Straight;
        i.channels = 4;
        let mut w = WebpParams {
            lossless: true,
            exact: false,
            ..WebpParams::default()
        };
        let s = ExportSettings {
            contract: LossContract::DecodedSampleLossless,
            encode: EncodeParams::Webp(w.clone()),
            ..Default::default()
        };
        let (_, errors, _) = evaluate(&i, &s, &Default::default());
        assert!(
            errors.iter().any(|e| e.message.contains("exact")),
            "{errors:?}"
        );

        w.exact = true;
        let s = ExportSettings {
            contract: LossContract::DecodedSampleLossless,
            encode: EncodeParams::Webp(w),
            ..Default::default()
        };
        let (_, errors, _) = evaluate(&i, &s, &Default::default());
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn animation_into_a_still_format_is_refused_not_flattened() {
        let mut i = info(Format::Gif);
        i.is_animation = true;
        i.frames = (0..3)
            .map(|index| FrameInfo {
                index,
                width: 800,
                height: 600,
                x: 0,
                y: 0,
                duration_ms: Some(100.0),
                disposal: None,
                blend: None,
            })
            .collect();
        let (_, errors, _) = evaluate(&i, &png_settings(), &Default::default());
        assert!(
            errors
                .iter()
                .any(|e| e.message.contains("cannot store more than one")),
            "{errors:?}"
        );
    }

    #[test]
    fn original_preservation_rejects_a_format_change() {
        let s = ExportSettings {
            contract: LossContract::OriginalPreservation,
            encode: EncodeParams::Jpeg(JpegParams::default()),
            ..Default::default()
        };
        let (summary, errors, _) = evaluate(&info(Format::Png), &s, &Default::default());
        assert!(!errors.is_empty());
        assert!(!summary.contract_notes.is_empty());
        assert_ne!(
            summary.effective_contract,
            LossContract::OriginalPreservation
        );
    }

    #[test]
    fn reversible_jpeg_storage_needs_an_eligible_jpeg_and_the_right_mode() {
        let mut i = info(Format::Jpeg);
        i.jxl_reconstruction_eligible = false;
        let s = ExportSettings {
            contract: LossContract::ReversibleJpegStorage,
            encode: EncodeParams::Jxl(Default::default()),
            ..Default::default()
        };
        let (_, errors, _) = evaluate(&i, &s, &Default::default());
        assert!(errors.iter().any(|e| e.message.contains("not eligible")));
        assert!(errors
            .iter()
            .any(|e| e.message.contains("JPEG-reconstruction")));
    }

    #[test]
    fn metadata_lock_requires_preserve_compatible() {
        let mut s = png_settings();
        s.locks.metadata = true;
        s.metadata.policy = MetadataPolicy::StripOptional;
        let (_, errors, _) = evaluate(&info(Format::Png), &s, &Default::default());
        assert!(errors.iter().any(|e| e.message.contains("metadata lock")));
    }

    #[test]
    fn geometry_lock_rejects_orientation_application() {
        let mut i = info(Format::Jpeg);
        i.orientation = Some(Orientation(6));
        let mut s = png_settings();
        s.locks.geometry = true;
        let (_, errors, _) = evaluate(&i, &s, &Default::default());
        assert!(errors
            .iter()
            .any(|e| e.message.contains("orientation change")));
    }

    #[test]
    fn density_only_change_is_never_lossy_and_never_geometric_resampling() {
        let mut s = png_settings();
        s.geometry.density = DensityChange::Set {
            x: 300.0,
            y: 300.0,
            unit: do_types::geometry::DensityUnit::PerInch,
        };
        let (summary, errors, _) = evaluate(&info(Format::Png), &s, &Default::default());
        assert!(errors.is_empty());
        let e = summary
            .entries
            .iter()
            .find(|e| e.summary.contains("density"))
            .unwrap();
        assert!(!e.lossy);
        assert!(e.summary.contains("pixel dimensions unchanged"));
    }

    #[test]
    fn masks_without_preprocessing_produce_the_documented_warning() {
        let masks = ProtectionMasks {
            regions: vec![do_types::settings::MaskRegion {
                id: "a".into(),
                name: "a".into(),
                points: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]],
                feather_px: 0.0,
                strength: 1.0,
                enabled: true,
            }],
            invert: false,
        };
        let (_, _, warnings) = evaluate(&info(Format::Png), &png_settings(), &masks);
        assert!(
            warnings.iter().any(|w| w.contains("quantisation")),
            "{warnings:?}"
        );
    }

    #[test]
    fn hdr_into_an_sdr_only_destination_fails_unless_tone_mapping_is_explicit() {
        let mut i = info(Format::Avif);
        i.hdr_signaled = true;
        let s = ExportSettings {
            encode: EncodeParams::Jpeg(JpegParams::default()),
            ..Default::default()
        };
        let (_, errors, _) = evaluate(&i, &s, &Default::default());
        assert!(errors.iter().any(|e| e.message.contains("HDR")));

        let s = ExportSettings {
            encode: EncodeParams::Jpeg(JpegParams::default()),
            color: do_types::color::ColorSettings {
                hdr: do_types::color::HdrPolicy::ToneMap {
                    operator: do_types::color::ToneMapOperator::ReinhardLuminance,
                    target_nits: 203.0,
                },
                ..Default::default()
            },
            ..Default::default()
        };
        let (summary, errors, _) = evaluate(&i, &s, &Default::default());
        assert!(errors.is_empty(), "{errors:?}");
        assert!(summary
            .entries
            .iter()
            .any(|e| e.summary.contains("tone-mapped")));
    }
}
