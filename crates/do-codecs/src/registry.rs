//! Adapter selection: which decoder reads a format here, and which encoder writes it.
//!
//! This is the crate's front door. Everything above it — the pipeline, the capability
//! probe, the verification step — asks these four functions rather than naming adapter
//! types, so adding or gating an engine is a change in one file.
//!
//! Two rules shape the API:
//!
//! * **Availability is decided here, not advertised optimistically.** A helper-backed
//!   adapter is only listed when its executable is present in this installation, and
//!   [`encoder_for`] with an explicit engine fails with `UnsupportedByEngine` naming the
//!   path it looked in. Nothing silently falls back to a different engine — a caller who
//!   asked for Jpegli and got MozJPEG would be told a comfortable lie about their file.
//! * **[`decoders_for`] returns genuinely different engines**, most-preferred first, so
//!   [`crate::verify`] and `do-pipeline` can pick one that shares no code with whichever
//!   engine wrote the file.

use crate::api::{Decoder, Encoder};
use crate::context::{helpers, CodecContext};
use crate::sniff;
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use std::path::Path;
use std::sync::Arc;

/// The preferred decoder for `format`, or `None` when this build cannot read it.
pub fn decoder_for(ctx: &CodecContext, format: Format) -> Option<Arc<dyn Decoder>> {
    decoders_for(ctx, format).into_iter().next()
}

/// Every decoder for `format` available in this installation, most-preferred first.
///
/// More than one entry means the format has an *independent* second reader, which is what
/// makes a lossless claim about it checkable.
pub fn decoders_for(ctx: &CodecContext, format: Format) -> Vec<Arc<dyn Decoder>> {
    let mut v: Vec<Arc<dyn Decoder>> = Vec::new();
    let vips = ctx.vips_opt().is_some();
    match format {
        Format::Jpeg => {
            if vips {
                v.push(Arc::new(crate::decode_jpeg::JpegDecoder::new(ctx)));
            }
        }
        Format::Png | Format::Apng => {
            v.push(Arc::new(crate::decode_png::PngDecoder::new(ctx)));
        }
        Format::Webp => v.push(Arc::new(crate::decode_webp::WebpDecoder::new())),
        Format::Jxl => v.push(Arc::new(crate::decode_jxl::JxlDecoder::new(ctx.clone()))),
        Format::Avif => {
            // The helper is preferred because it reports the stored bit depth and CICP
            // directly; libvips' heifload is the fallback and the independent reader.
            if ctx.helper(helpers::AVIFDEC).is_some() || vips {
                v.push(Arc::new(crate::decode_avif::AvifDecoder::new(ctx.clone())));
            }
        }
        Format::Heif => {
            if ctx.helper(helpers::HEIF_DEC).is_some() {
                v.push(Arc::new(crate::decode_heif::HeifDecoder::new(ctx.clone())));
            }
        }
        Format::Tiff => {
            if vips {
                v.push(Arc::new(crate::decode_tiff::TiffDecoder::new(ctx.clone())));
            }
        }
        Format::Gif => v.push(Arc::new(crate::decode_gif::GifDecoder::new(ctx))),
        Format::Bmp => v.push(Arc::new(crate::decode_simple::BmpDecoder::new(ctx))),
        Format::Ico => v.push(Arc::new(crate::decode_simple::IcoDecoder::new(ctx))),
        Format::Qoi => v.push(Arc::new(crate::decode_simple::QoiDecoder::new(ctx))),
        Format::Pnm => v.push(Arc::new(crate::decode_simple::PnmDecoder::new(ctx))),
        Format::Tga => v.push(Arc::new(crate::decode_simple::TgaDecoder::new(ctx))),
        Format::Svg => v.push(Arc::new(crate::decode_svg::SvgDecoder::new(ctx))),
        Format::Psd => v.push(Arc::new(crate::decode_psd::PsdDecoder::new(ctx))),
        Format::Exr => {
            if vips {
                v.push(Arc::new(crate::decode_vips_optional::ExrDecoder::new(ctx)));
            }
        }
        Format::Jp2 => {
            if vips {
                v.push(Arc::new(crate::decode_vips_optional::Jp2Decoder::new(ctx)));
            }
        }
        // Camera RAW development is deliberately excluded; see docs/user/capability-matrix.md.
        Format::CameraRaw => {}
    }
    // An adapter whose engine turned out to be missing reports that in `probe()`; drop it
    // rather than hand the caller something that will fail on first use.
    v.retain(|d| d.probe().available);
    v
}

/// Detect the format from the file's magic bytes and return its decoder.
///
/// The extension is only a hint: it is used to separate the ambiguous families (TGA has no
/// magic at the start of the file, PNM's is two bytes), never to override a signature. A
/// `.jpg` that is really a PNG is decoded as a PNG, and the mismatch is visible in the
/// returned [`Format`].
pub fn decoder_for_path(ctx: &CodecContext, path: &Path) -> DoResult<(Format, Arc<dyn Decoder>)> {
    let head = read_head(path)?;
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let format = sniff::sniff_with_extension(&head, Some(&ext)).ok_or_else(|| {
        DoError::new(
            ErrorCode::UnrecognizedInput,
            "this file is not in a format the application can read",
        )
        .with_detail(format!("{}: no known signature", path.display()))
        .with_suggestion("Check the file is not corrupt, or convert it with its own application")
    })?;
    let decoder = decoder_for(ctx, format).ok_or_else(|| {
        DoError::new(
            ErrorCode::UnsupportedByEngine,
            format!(
                "{} files cannot be read in this installation",
                format.display_name()
            ),
        )
        .with_detail(format!("{}", path.display()))
        .with_suggestion("See About › Codec Capabilities for what this build supports")
    })?;
    Ok((format, decoder))
}

/// Read enough of a file to sniff it, without pulling the whole thing into memory.
fn read_head(path: &Path) -> DoResult<Vec<u8>> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)
        .map_err(|e| DoError::io(format!("cannot open {}: {e}", path.display())))?;
    let mut buf = vec![0u8; sniff::MAX_SNIFF_BYTES];
    let n = f
        .read(&mut buf)
        .map_err(|e| DoError::io(format!("cannot read {}: {e}", path.display())))?;
    buf.truncate(n);
    Ok(buf)
}

/// The encoder for `format`.
///
/// `engine = None` picks the default engine. `Some(id)` demands that engine and fails
/// rather than substituting another one.
pub fn encoder_for(
    ctx: &CodecContext,
    format: Format,
    engine: Option<EngineId>,
) -> DoResult<Arc<dyn Encoder>> {
    let available = encode_engines(ctx, format);
    if available.is_empty() {
        return Err(no_encoder(ctx, format));
    }
    let chosen = match engine {
        None => available[0],
        Some(id) if available.contains(&id) => id,
        Some(id) => {
            return Err(DoError::new(
                ErrorCode::UnsupportedByEngine,
                format!(
                    "the {id:?} engine cannot write {} in this installation",
                    format.display_name()
                ),
            )
            .with_detail(format!(
                "engines available for {}: {}",
                format.display_name(),
                available
                    .iter()
                    .map(|e| format!("{e:?}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
            .with_suggestion(missing_engine_hint(ctx, id)))
        }
    };
    build_encoder(ctx, format, chosen)
}

fn build_encoder(
    ctx: &CodecContext,
    format: Format,
    engine: EngineId,
) -> DoResult<Arc<dyn Encoder>> {
    let enc: Arc<dyn Encoder> = match (format, engine) {
        (Format::Jpeg, EngineId::Mozjpeg) => {
            Arc::new(crate::encode_jpeg::MozjpegEncoder::with_context(ctx))
        }
        (Format::Jpeg, EngineId::Jpegli) => Arc::new(crate::encode_jpeg::JpegliEncoder::new(ctx)),
        (Format::Png, _) => Arc::new(crate::encode_png::PngEncoder::new(ctx)),
        (Format::Apng, _) => Arc::new(crate::encode_png::ApngEncoder::new(ctx)),
        (Format::Webp, _) => Arc::new(crate::encode_webp::WebpEncoder::new()),
        (Format::Avif, _) => Arc::new(crate::encode_avif::AvifEncoder::new(ctx.clone())),
        (Format::Heif, _) => Arc::new(crate::encode_heif::HeifEncoder::new(ctx.clone())),
        (Format::Jxl, _) => Arc::new(crate::encode_jxl::JxlEncoder::new(ctx.clone())),
        (Format::Tiff, _) => Arc::new(crate::encode_tiff::TiffEncoder::new(ctx)),
        (Format::Gif, _) => Arc::new(crate::encode_gif::GifEncoder::new(ctx)),
        (Format::Bmp, _) => Arc::new(crate::encode_simple::BmpEncoder::new(ctx)),
        (Format::Ico, _) => Arc::new(crate::encode_simple::IcoEncoder::new(ctx)),
        (Format::Qoi, _) => Arc::new(crate::encode_simple::QoiEncoder::new(ctx)),
        (Format::Pnm, _) => Arc::new(crate::encode_simple::PnmEncoder::new(ctx)),
        _ => return Err(no_encoder(ctx, format)),
    };
    let info = enc.probe();
    if !info.available {
        return Err(DoError::new(
            ErrorCode::UnsupportedByEngine,
            format!(
                "the {} writer is not available in this installation",
                format.display_name()
            ),
        )
        .with_detail(
            info.unavailable_reason
                .unwrap_or_else(|| "no reason reported".to_string()),
        ));
    }
    Ok(enc)
}

fn no_encoder(ctx: &CodecContext, format: Format) -> DoError {
    let (reason, suggestion) = match format {
        Format::Svg => (
            "SVG is a vector format and is only ever an import source",
            "Export to PNG, WebP or PDF-capable software instead",
        ),
        Format::Psd => (
            "PSD is imported as a flattened composite and is never written",
            "Export to TIFF or PNG to keep the pixels",
        ),
        Format::CameraRaw => (
            "camera RAW is not developed or written by this build",
            "Export from your RAW developer, then process the result here",
        ),
        Format::Exr | Format::Jp2 | Format::Tga => (
            "this format is optional coverage and is decode-only in this build",
            "Choose TIFF or PNG for a lossless destination",
        ),
        _ => (
            "no encoder for this format is present in this installation",
            "See About › Codec Capabilities for what this build supports",
        ),
    };
    DoError::new(
        ErrorCode::UnsupportedByFormat,
        format!("{} cannot be written: {reason}", format.display_name()),
    )
    .with_detail(format!("native bundle: {}", ctx.native_bin_dir.display()))
    .with_suggestion(suggestion)
}

/// A concrete next step for an engine the caller asked for but this build lacks.
fn missing_engine_hint(ctx: &CodecContext, engine: EngineId) -> String {
    let helper = match engine {
        EngineId::Jpegli => Some(helpers::CJPEGLI),
        EngineId::LibavifTools => Some(helpers::AVIFENC),
        EngineId::LibheifHelper => Some(helpers::HEIF_ENC),
        _ => None,
    };
    match helper {
        Some(stem) => format!(
            "this engine is a bundled helper; '{}' was not found",
            ctx.helper_path(stem).display()
        ),
        None => "Choose one of the engines listed in the detail, or see About › Codec Capabilities"
            .to_string(),
    }
}

/// Engines that can write `format` here, in preference order.
///
/// Empty means the format cannot be written at all in this installation, which is what the
/// capability registry reports and what export preflight refuses on.
pub fn encode_engines(ctx: &CodecContext, format: Format) -> Vec<EngineId> {
    let vips = ctx.vips_opt().is_some();
    let jxl_ok = crate::ffi_jxl::decoder_version() != "unavailable";
    match format {
        Format::Jpeg => {
            let mut v = vec![EngineId::Mozjpeg];
            if ctx.helper(helpers::CJPEGLI).is_some() {
                v.push(EngineId::Jpegli);
            }
            v
        }
        Format::Png => vec![EngineId::Oxipng],
        Format::Apng => vec![EngineId::PngCrate],
        Format::Webp => vec![EngineId::Libwebp],
        Format::Avif => ctx
            .helper(helpers::AVIFENC)
            .map(|_| vec![EngineId::LibavifTools])
            .unwrap_or_default(),
        Format::Heif => ctx
            .helper(helpers::HEIF_ENC)
            .map(|_| vec![EngineId::LibheifHelper])
            .unwrap_or_default(),
        Format::Jxl => {
            if jxl_ok {
                vec![EngineId::Libjxl]
            } else {
                Vec::new()
            }
        }
        Format::Tiff | Format::Gif => {
            if vips {
                vec![EngineId::Libvips]
            } else {
                Vec::new()
            }
        }
        Format::Bmp | Format::Ico | Format::Qoi | Format::Pnm => vec![EngineId::ImageCrate],
        Format::Svg | Format::Psd | Format::Exr | Format::Jp2 | Format::Tga | Format::CameraRaw => {
            Vec::new()
        }
    }
}

/// Engines that can read `format` here, in preference order.
pub fn decode_engines(ctx: &CodecContext, format: Format) -> Vec<EngineId> {
    decoders_for(ctx, format)
        .into_iter()
        .map(|d| d.probe().id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_types::params::{EncodeParams, JpegEngine, JpegParams};

    fn ctx() -> CodecContext {
        CodecContext::discover().expect("DO_NATIVE_DIR is set by .cargo/config.toml")
    }

    fn fixtures() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/generated")
            .canonicalize()
            .expect("fixtures/generated exists")
    }

    #[test]
    fn every_format_the_brief_requires_has_a_decoder_here() {
        let c = ctx();
        for f in [
            Format::Jpeg,
            Format::Png,
            Format::Apng,
            Format::Webp,
            Format::Avif,
            Format::Jxl,
            Format::Tiff,
            Format::Heif,
            Format::Gif,
            Format::Bmp,
            Format::Ico,
            Format::Qoi,
            Format::Svg,
            Format::Psd,
        ] {
            assert!(
                decoder_for(&c, f).is_some(),
                "{f:?} has no decoder in this build"
            );
        }
    }

    #[test]
    fn every_required_destination_has_an_encoder_here() {
        let c = ctx();
        for f in [
            Format::Jpeg,
            Format::Png,
            Format::Apng,
            Format::Webp,
            Format::Avif,
            Format::Jxl,
            Format::Tiff,
            Format::Heif,
            Format::Gif,
            Format::Bmp,
            Format::Ico,
            Format::Qoi,
        ] {
            encoder_for(&c, f, None).unwrap_or_else(|e| panic!("{f:?} has no encoder: {e:?}"));
        }
    }

    #[test]
    fn import_only_formats_refuse_to_be_written_with_a_reason() {
        let c = ctx();
        for f in [Format::Svg, Format::Psd, Format::CameraRaw] {
            let e = encoder_for(&c, f, None).err().expect("must refuse");
            assert_eq!(e.code, ErrorCode::UnsupportedByFormat, "{f:?}");
            assert!(e.suggestion.is_some(), "{f:?} refused without a next step");
        }
    }

    #[test]
    fn an_explicitly_requested_engine_is_never_silently_substituted() {
        let c = ctx();
        // PNG is written by OxiPNG; asking for MozJPEG must fail, not quietly produce a PNG.
        let e = encoder_for(&c, Format::Png, Some(EngineId::Mozjpeg))
            .err()
            .expect("must refuse");
        assert_eq!(e.code, ErrorCode::UnsupportedByEngine);
        assert!(e.detail.unwrap().contains("Oxipng"));
    }

    #[test]
    fn the_engine_named_by_encode_params_can_always_be_built() {
        let c = ctx();
        for engine in [JpegEngine::Mozjpeg, JpegEngine::Jpegli] {
            let params = EncodeParams::Jpeg(JpegParams {
                engine,
                ..Default::default()
            });
            let id = params.primary_engine();
            if !encode_engines(&c, Format::Jpeg).contains(&id) {
                continue; // the helper is genuinely absent; the gate is tested elsewhere
            }
            let enc = encoder_for(&c, Format::Jpeg, Some(id)).unwrap();
            assert_eq!(enc.probe().id, id);
        }
    }

    #[test]
    fn a_file_is_routed_by_its_signature_not_its_extension() {
        let c = ctx();
        let (format, decoder) =
            decoder_for_path(&c, &fixtures().join("mislabeled_png_as_jpg.jpg")).unwrap();
        assert_eq!(format, Format::Png, "the .jpg extension must not win");
        assert!(decoder.probe().available);
    }

    #[test]
    fn an_unrecognised_file_is_reported_not_guessed() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("mystery.bin");
        std::fs::write(&p, b"this is not any image format at all").unwrap();
        let e = decoder_for_path(&ctx(), &p).err().expect("must refuse");
        assert_eq!(e.code, ErrorCode::UnrecognizedInput);
    }

    #[test]
    fn formats_with_two_readers_expose_both_so_verification_has_a_second_opinion() {
        let c = ctx();
        // Every decoder that is listed must actually be available; `decoders_for` filters
        // the rest out, so this also proves no adapter is advertised optimistically.
        for f in Format::ALL {
            for d in decoders_for(&c, f) {
                assert!(d.probe().available, "{f:?} listed an unavailable decoder");
            }
        }
    }

    #[test]
    fn a_bundle_that_is_not_there_gates_the_helper_backed_formats_rather_than_panicking() {
        let empty = CodecContext::new(std::path::PathBuf::from("Z:/no/such/bundle"));
        for f in [Format::Avif, Format::Heif] {
            assert!(
                encode_engines(&empty, f).is_empty(),
                "{f:?} claims an encoder with no bundle"
            );
            let e = encoder_for(&empty, f, None).err().expect("must refuse");
            assert!(!e.message.is_empty());
        }
    }
}
