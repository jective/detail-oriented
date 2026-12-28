//! Bridging helpers between [`do_vips::Image`] and [`do_raster::Raster`].
//!
//! libvips is the decoder of record for JPEG, TIFF, GIF and HEIF in this build, and the
//! encoder of record for TIFF and GIF. These helpers keep the sample-precision and
//! colour-model mapping in one place so every libvips-backed adapter agrees.

use crate::api::MetadataBlobs;
use crate::pixels;
use do_raster::{ColorInfo, Raster, Samples};
use do_types::capability::{PixelModel, SamplePrecision};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::geometry::{Density, DensityUnit, Orientation};
use do_types::inspect::AlphaMode;
use do_vips::ffi::{BandFormat, Interpretation};
use do_vips::{Arg, Image, Vips};

/// libvips metadata field names this crate reads and writes.
pub mod fields {
    /// ICC profile blob.
    pub const ICC: &str = "icc-profile-data";
    /// EXIF blob (libvips stores the raw TIFF-structured block).
    pub const EXIF: &str = "exif-data";
    /// XMP packet.
    pub const XMP: &str = "xmp-data";
    /// IPTC-IIM block.
    pub const IPTC: &str = "iptc-data";
    /// EXIF orientation, normalised by libvips to 1–8.
    pub const ORIENTATION: &str = "orientation";
    /// Number of pages/frames in the source.
    pub const N_PAGES: &str = "n-pages";
    /// Height of a single page inside a toilet-roll image.
    pub const PAGE_HEIGHT: &str = "page-height";
    /// Per-frame delays in milliseconds (GIF/WebP/APNG).
    pub const DELAY: &str = "delay";
    /// Loop count (0 = forever).
    pub const LOOP: &str = "loop";
    /// GIF palette bit depth reported by `gifload`.
    pub const GIF_PALETTE: &str = "gif-palette";
    /// libvips' JPEG chroma subsample mode string, when the loader provides one.
    pub const JPEG_CHROMA: &str = "jpeg-chroma-subsample";
    /// Bits per sample reported by `heifload`/`tiffload` for >8-bit sources.
    pub const BITS_PER_SAMPLE: &str = "bits-per-sample";
    /// libvips' interlaced/progressive flag.
    pub const INTERLACED: &str = "interlaced";
    /// HEIF compression name ("av1", "hevc").
    pub const HEIF_COMPRESSION: &str = "heif-compression";
}

/// Map a libvips band format to a sample-precision tag.
pub fn precision_of(format: BandFormat) -> DoResult<SamplePrecision> {
    Ok(match format {
        BandFormat::UChar => SamplePrecision::Int8,
        BandFormat::UShort => SamplePrecision::Int16,
        BandFormat::Float => SamplePrecision::Float32,
        other => {
            return Err(DoError::new(
                ErrorCode::UnsupportedVariant,
                format!("libvips band format {other:?} is not a supported sample type"),
            )
            .with_suggestion(
                "Signed, 32-bit integer and complex sample formats are not decoded by this build",
            ))
        }
    })
}

/// Pixel model for a libvips interpretation and band count.
///
/// libvips does not distinguish "3 bands, sRGB" from "3 bands, some other RGB"; the ICC
/// profile travels separately in [`ColorInfo`].
pub fn model_of(interp: Interpretation, bands: i32, has_alpha: bool) -> DoResult<PixelModel> {
    Ok(match interp {
        Interpretation::Cmyk => {
            if bands != 4 {
                return Err(DoError::new(
                    ErrorCode::UnsupportedVariant,
                    format!("CMYK image with {bands} bands is not decodable"),
                ));
            }
            PixelModel::Cmyk
        }
        Interpretation::BW | Interpretation::Grey16 => {
            if has_alpha {
                PixelModel::GrayAlpha
            } else {
                PixelModel::Gray
            }
        }
        _ => match bands {
            1 => PixelModel::Gray,
            2 => PixelModel::GrayAlpha,
            3 => PixelModel::Rgb,
            4 => PixelModel::Rgba,
            n => {
                return Err(DoError::new(
                    ErrorCode::UnsupportedVariant,
                    format!("{n}-band images are not decodable by this build"),
                )
                .with_suggestion("Extra channels beyond RGBA/CMYK are reported, not decoded"))
            }
        },
    })
}

/// Read a libvips image into a [`Raster`] at its own band format.
///
/// `nominal_precision` lets a caller preserve a narrower source precision (10/12-bit AVIF
/// or HEIF stored in `ushort`) while the samples stay in a `u16` buffer.
pub fn image_to_raster(
    img: &Image,
    nominal_precision: Option<SamplePrecision>,
) -> DoResult<Raster> {
    let width = img.width();
    let height = img.height();
    let bands = img.bands();
    if width <= 0 || height <= 0 || bands <= 0 {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            format!("libvips image has degenerate geometry {width}x{height}x{bands}"),
        ));
    }
    let format = img.format();
    let stored = precision_of(format)?;
    let has_alpha = img.has_alpha();
    let model = model_of(img.interpretation(), bands, has_alpha)?;
    let raw = img.to_memory()?;
    let expected = width as usize * height as usize * bands as usize * format.size();
    if raw.len() != expected {
        return Err(DoError::internal(format!(
            "libvips returned {} bytes, {expected} expected",
            raw.len()
        )));
    }
    let samples = match format {
        BandFormat::UChar => Samples::U8(raw),
        BandFormat::UShort => Samples::U16(pixels::u16_from_ne_bytes(&raw)?),
        BandFormat::Float => Samples::F32(pixels::f32_from_ne_bytes(&raw)?),
        _ => unreachable!("precision_of rejected other formats"),
    };
    let alpha = if has_alpha && !matches!(model, PixelModel::Cmyk) {
        AlphaMode::Straight
    } else {
        AlphaMode::None
    };
    Raster::new(
        width as u32,
        height as u32,
        bands as u8,
        model,
        alpha,
        nominal_precision.unwrap_or(stored),
        samples,
        color_of(img),
    )
}

/// Colour interpretation carried by a libvips image.
pub fn color_of(img: &Image) -> ColorInfo {
    ColorInfo {
        icc: img.get_blob(fields::ICC),
        cicp: None,
        linear: matches!(
            img.interpretation(),
            Interpretation::ScRgb | Interpretation::Xyz
        ),
        hdr_peak_nits: None,
    }
}

/// Metadata blobs carried by a libvips image.
pub fn metadata_of(img: &Image) -> MetadataBlobs {
    MetadataBlobs {
        icc: img.get_blob(fields::ICC),
        exif: img.get_blob(fields::EXIF),
        xmp: img.get_blob(fields::XMP),
        iptc: img.get_blob(fields::IPTC),
        native_text: Vec::new(),
    }
}

/// EXIF orientation reported by the loader (never applied to pixels here).
pub fn orientation_of(img: &Image) -> Option<Orientation> {
    img.get_int(fields::ORIENTATION)
        .map(|v| Orientation(v.clamp(1, 8) as u8))
        .filter(|o| o.is_valid())
}

/// Density from libvips' pixels-per-millimetre resolution fields.
///
/// libvips stores px/mm; a value of 0 or the default 1.0 px/mm (which libvips uses when a
/// file declares nothing) is reported as unknown rather than invented as 25.4 dpi.
pub fn density_of(img: &Image) -> Option<Density> {
    let (x, y) = (img.xres(), img.yres());
    if x <= 0.0 || y <= 0.0 {
        return None;
    }
    // libvips' "no resolution" default is exactly 1.0 px/mm on both axes.
    if (x - 1.0).abs() < f64::EPSILON && (y - 1.0).abs() < f64::EPSILON {
        return None;
    }
    Some(Density {
        x: x * 25.4,
        y: y * 25.4,
        unit: DensityUnit::PerInch,
    })
}

/// Per-frame delays in milliseconds, if the loader provided them.
pub fn delays_of(img: &Image) -> Option<Vec<f64>> {
    img.get_array_int(fields::DELAY)
        .map(|v| v.into_iter().map(|d| d as f64).collect())
}

/// Split a toilet-roll (vertically stacked pages) libvips image into per-page images.
pub fn split_pages(img: &Image, page_height: i32) -> DoResult<Vec<Image>> {
    if page_height <= 0 {
        return Err(DoError::internal("page height must be positive"));
    }
    let total = img.height();
    if total % page_height != 0 {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            format!(
                "toilet-roll height {total} is not a multiple of the page height {page_height}"
            ),
        ));
    }
    let n = total / page_height;
    let mut out = Vec::with_capacity(n as usize);
    for i in 0..n {
        out.push(extract_page(img, i, page_height)?);
    }
    Ok(out)
}

/// Extract page `index` from a toilet-roll image.
pub fn extract_page(img: &Image, index: i32, page_height: i32) -> DoResult<Image> {
    // `vips_extract_area`'s image argument is called `input`, not `in`.
    img.op_as(
        "input",
        "extract_area",
        &[
            ("left", Arg::Int(0)),
            ("top", Arg::Int(index * page_height)),
            ("width", Arg::Int(img.width())),
            ("height", Arg::Int(page_height)),
        ],
        "",
    )
}

/// Build a libvips image from a raster (samples are copied).
pub fn raster_to_image(vips: &'static Vips, r: &Raster) -> DoResult<Image> {
    let (bytes, format) = match &r.samples {
        Samples::U8(v) => (v.clone(), BandFormat::UChar),
        Samples::U16(v) => (
            {
                let mut b = Vec::with_capacity(v.len() * 2);
                for s in v {
                    b.extend_from_slice(&s.to_ne_bytes());
                }
                b
            },
            BandFormat::UShort,
        ),
        Samples::F32(v) => (
            {
                let mut b = Vec::with_capacity(v.len() * 4);
                for s in v {
                    b.extend_from_slice(&s.to_ne_bytes());
                }
                b
            },
            BandFormat::Float,
        ),
    };
    let img = vips.image_from_memory(
        &bytes,
        r.width as i32,
        r.height as i32,
        r.channels as i32,
        format,
    )?;
    // Tell libvips how to interpret the bands so savers pick the right photometric tag.
    let interp = match (r.model, format) {
        (PixelModel::Cmyk, _) => "cmyk",
        (PixelModel::Gray | PixelModel::GrayAlpha, BandFormat::UShort) => "grey16",
        (PixelModel::Gray | PixelModel::GrayAlpha, _) => "b-w",
        (_, BandFormat::UShort) => "rgb16",
        (_, BandFormat::Float) => "scrgb",
        _ => "srgb",
    };
    // A `Raster` carries no density; callers that want one set `xres`/`yres` themselves
    // through [`set_density`] with the value from `EncodeInput::density`.
    img.op("copy", &[], &format!("interpretation={interp}"))
}

/// Write a physical density onto an image as libvips' pixels-per-millimetre resolution.
pub fn set_density(img: &mut Image, d: &Density) -> DoResult<()> {
    let (x, y) = match d.unit {
        DensityUnit::PerInch => (d.x / 25.4, d.y / 25.4),
        DensityUnit::PerCm => (d.x / 10.0, d.y / 10.0),
        DensityUnit::PerMeter => (d.x / 1000.0, d.y / 1000.0),
        // A pure ratio has no physical meaning for libvips' px/mm fields.
        DensityUnit::NoUnit => return Ok(()),
    };
    if x > 0.0 && y > 0.0 {
        img.set_double("xres", x)?;
        img.set_double("yres", y)?;
    }
    Ok(())
}

/// Stack a sequence of equally sized rasters into one toilet-roll image and set
/// `page-height`, which is how libvips' `tiffsave`/`gifsave`/`webpsave` write multi-page
/// and animated output.
pub fn sequence_to_toilet_roll(vips: &'static Vips, frames: &[Raster]) -> DoResult<(Image, i32)> {
    let first = frames.first().ok_or_else(|| {
        DoError::new(
            ErrorCode::IncompatibleParameters,
            "no frames supplied for a multi-page encode",
        )
    })?;
    for f in frames {
        if f.width != first.width
            || f.height != first.height
            || f.channels != first.channels
            || f.samples.format() != first.samples.format()
        {
            return Err(DoError::new(
                ErrorCode::IncompatibleParameters,
                "multi-page output requires every page to share geometry, channels and precision",
            )
            .with_suggestion("Export separate files, or resize pages to a common size first"));
        }
    }
    // Concatenate the sample buffers; all pages have the same layout.
    let stacked = match first.samples.format() {
        do_types::preview::SampleFormat::U8 => {
            let mut all = Vec::new();
            for f in frames {
                match &f.samples {
                    Samples::U8(v) => all.extend_from_slice(v),
                    _ => unreachable!("format checked"),
                }
            }
            Samples::U8(all)
        }
        do_types::preview::SampleFormat::U16 => {
            let mut all = Vec::new();
            for f in frames {
                match &f.samples {
                    Samples::U16(v) => all.extend_from_slice(v),
                    _ => unreachable!("format checked"),
                }
            }
            Samples::U16(all)
        }
        do_types::preview::SampleFormat::F32 => {
            let mut all = Vec::new();
            for f in frames {
                match &f.samples {
                    Samples::F32(v) => all.extend_from_slice(v),
                    _ => unreachable!("format checked"),
                }
            }
            Samples::F32(all)
        }
    };
    let roll = Raster::new(
        first.width,
        first.height * frames.len() as u32,
        first.channels,
        first.model,
        first.alpha,
        first.source_precision,
        stacked,
        first.color.clone(),
    )?;
    let img = raster_to_image(vips, &roll)?;
    Ok((img, first.height as i32))
}

/// Set `page-height`, `delay` and `loop` on an image so libvips writes animation metadata.
///
/// `vips_loop` is libvips' own `loop` metadatum — the **number of plays**, with `0`
/// meaning infinite — *not* a container's repeat count. The two differ by one for GIF (see
/// `encode_gif::vips_loop_value`), so callers convert before calling this.
pub fn set_animation_metadata(
    img: &mut Image,
    page_height: i32,
    delays_ms: &[f64],
    vips_loop: u32,
) -> DoResult<()> {
    img.set_int(fields::PAGE_HEIGHT, page_height)?;
    let delays: Vec<i32> = delays_ms
        .iter()
        .map(|d| d.round().max(0.0) as i32)
        .collect();
    img.set_array_int(fields::DELAY, &delays)?;
    img.set_int(fields::LOOP, vips_loop as i32)?;
    Ok(())
}

/// Attach metadata blobs to an image before saving. Returns the kinds that were set.
pub fn attach_metadata(
    img: &mut Image,
    blobs: &MetadataBlobs,
) -> DoResult<Vec<do_types::capability::MetadataKind>> {
    use do_types::capability::MetadataKind;
    let mut done = Vec::new();
    if let Some(icc) = &blobs.icc {
        img.set_blob(fields::ICC, icc)?;
        done.push(MetadataKind::Icc);
    }
    if let Some(exif) = &blobs.exif {
        img.set_blob(fields::EXIF, exif)?;
        done.push(MetadataKind::Exif);
    }
    if let Some(xmp) = &blobs.xmp {
        img.set_blob(fields::XMP, xmp)?;
        done.push(MetadataKind::Xmp);
    }
    if let Some(iptc) = &blobs.iptc {
        img.set_blob(fields::IPTC, iptc)?;
        done.push(MetadataKind::Iptc);
    }
    Ok(done)
}

/// Resize with an explicit kernel using libvips `thumbnail_image`, which is the operation
/// the app uses everywhere geometry changes (ICO entry generation here; the pipeline uses
/// its own call in workstream B).
pub fn resize_to(
    img: &Image,
    width: i32,
    height: i32,
    kernel: do_types::geometry::ResampleKernel,
) -> DoResult<Image> {
    let k = kernel_name(kernel);
    img.op(
        "thumbnail_image",
        &[("width", Arg::Int(width))],
        &format!("height={height},size=force,kernel={k}"),
    )
}

/// libvips kernel nickname for a [`do_types::geometry::ResampleKernel`].
pub fn kernel_name(k: do_types::geometry::ResampleKernel) -> &'static str {
    use do_types::geometry::ResampleKernel as K;
    match k {
        K::Nearest => "nearest",
        K::Box => "linear",
        K::Bilinear => "linear",
        K::CatmullRom => "cubic",
        K::MitchellNetravali => "mitchell",
        K::Lanczos2 => "lanczos2",
        K::Lanczos3 => "lanczos3",
        K::MagicKernelSharp2013 => "mks2013",
        K::MagicKernelSharp2021 => "mks2021",
    }
}

/// libvips option-string escaping for a value that may contain a comma or bracket.
///
/// libvips parses `name=value,name=value`; values are wrapped in `[]`-free quotes by
/// doubling nothing, so this helper simply refuses characters that would change the
/// parse rather than mis-escaping them.
pub fn safe_option_value(v: &str) -> DoResult<&str> {
    if v.contains(',') || v.contains('[') || v.contains(']') || v.contains('=') {
        return Err(DoError::internal(format!(
            "libvips option value '{v}' contains a delimiter"
        )));
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precision_mapping_rejects_unsupported_formats() {
        assert_eq!(
            precision_of(BandFormat::UChar).unwrap(),
            SamplePrecision::Int8
        );
        assert_eq!(
            precision_of(BandFormat::UShort).unwrap(),
            SamplePrecision::Int16
        );
        assert_eq!(
            precision_of(BandFormat::Float).unwrap(),
            SamplePrecision::Float32
        );
        assert_eq!(
            precision_of(BandFormat::Double).unwrap_err().code,
            ErrorCode::UnsupportedVariant
        );
        assert_eq!(
            precision_of(BandFormat::Complex).unwrap_err().code,
            ErrorCode::UnsupportedVariant
        );
    }

    #[test]
    fn model_mapping_covers_gray_rgb_cmyk_and_rejects_more() {
        assert_eq!(
            model_of(Interpretation::BW, 1, false).unwrap(),
            PixelModel::Gray
        );
        assert_eq!(
            model_of(Interpretation::Grey16, 2, true).unwrap(),
            PixelModel::GrayAlpha
        );
        assert_eq!(
            model_of(Interpretation::Srgb, 3, false).unwrap(),
            PixelModel::Rgb
        );
        assert_eq!(
            model_of(Interpretation::Srgb, 4, true).unwrap(),
            PixelModel::Rgba
        );
        assert_eq!(
            model_of(Interpretation::Cmyk, 4, false).unwrap(),
            PixelModel::Cmyk
        );
        assert_eq!(
            model_of(Interpretation::Cmyk, 3, false).unwrap_err().code,
            ErrorCode::UnsupportedVariant
        );
        assert_eq!(
            model_of(Interpretation::Multiband, 7, false)
                .unwrap_err()
                .code,
            ErrorCode::UnsupportedVariant
        );
    }

    #[test]
    fn option_values_with_delimiters_are_refused() {
        assert!(safe_option_value("lanczos3").is_ok());
        assert!(safe_option_value("a,b").is_err());
        assert!(safe_option_value("a=b").is_err());
        assert!(safe_option_value("a[b]").is_err());
    }

    #[test]
    fn kernel_names_are_libvips_nicknames() {
        use do_types::geometry::ResampleKernel as K;
        assert_eq!(kernel_name(K::Lanczos3), "lanczos3");
        assert_eq!(kernel_name(K::Nearest), "nearest");
        assert_eq!(kernel_name(K::MagicKernelSharp2021), "mks2021");
    }
}
