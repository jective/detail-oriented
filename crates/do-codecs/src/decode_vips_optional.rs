//! Optional decode-only coverage that the bundled libvips provides directly:
//! **OpenEXR** (`openexrload`) and **JPEG 2000** (`jp2kload`).
//!
//! # Why these two are here and not in their own files
//!
//! Neither format is a destination in this app (see [`crate::registry`]'s refusal text),
//! neither needs a parameter surface, and both reduce to "ask libvips for the samples and
//! describe honestly what came back". Keeping them together keeps the shape of that
//! honesty in one place.
//!
//! # Operation names, checked against this bundle
//!
//! * OpenEXR is **`openexrload`**, not `exrload` — the nickname libvips uses for the
//!   OpenEXR loader has no `exr` prefix, and asking for `exrload` finds nothing. The
//!   loader is compiled into `libvips-42.dll` itself (OpenEXR 3.1.13 in the bundle), not
//!   into one of the four shipped `vips-modules-8.18` DLLs, so it is available whenever
//!   libvips loads.
//! * JPEG 2000 is **`jp2kload`** (OpenJPEG 2.5.4), likewise compiled in.
//!
//! # `n-pages` on a JPEG 2000 is *not* a page count
//!
//! Measured on `fixtures/generated/jp2_rgb.jp2`: libvips reports `n-pages: 6` for a
//! single-image 320×240 file, and `[page=1]` loads it at 160×120, `[page=2]` at 80×60 …
//! `[page=5]` at 10×8. Those "pages" are the codestream's **resolution levels**, so this
//! adapter reports **one** frame and records the number of reduction levels as a fact
//! about the file instead of claiming six images. Reporting them as pages would make the
//! frame selector offer five smaller copies of the same picture.
//!
//! # OpenEXR always arrives as four float bands
//!
//! `openexrload` returns a 4-band `float`/`scrgb` image whether or not the file carried an
//! `A` channel (verified with a hand-built three-channel `R`,`G`,`B` EXR: libvips still
//! reported 4 bands). libvips does not expose the file's channel list, so the alpha
//! channel is described as [`AlphaMode::Unknown`] with a warning that says exactly that,
//! rather than asserting an alpha channel the file may not have.
//!
//! # `openexrload` delivers half-precision values in a float buffer
//!
//! Measured, not assumed. A hand-built EXR whose `R` channel is declared `FLOAT` and
//! stores `1/7 = 0.14285715` comes back as `0.14282227`, which is exactly the nearest
//! 16-bit float to `1/7`. libvips reads OpenEXR through the IlmImf **C** interface, whose
//! pixel type is `ImfRgba` — four `half` values — so a 32-bit-float EXR is rounded to
//! 16-bit float on the way in, and a `HALF` file and a `FLOAT` file are
//! indistinguishable afterwards.
//!
//! This is reported, never hidden: the samples land in an `f32` buffer (that is the band
//! format libvips hands over), the reported precision is
//! [`SamplePrecision::Float16`] because 16-bit float is the precision that actually
//! survived, and both the warnings and the decode notes state the rounding. Calling the
//! result `Float32` would be a claim about accuracy the decode does not have.
//!
//! JPEG 2000 keeps the `bits-per-sample` the loader reports (8 or 16 in this bundle's
//! OpenJPEG), so a 16-bit JP2 is not narrowed on the way in.

use crate::api::{check_cancel, Decoded, Decoder, FrameSelection};
use crate::context::CodecContext;
use crate::decode_avif::{file_digest_and_size, require_magic};
use crate::decode_png::icc_summary;
use crate::limits;
use crate::vips_util;
use do_raster::{Raster, RasterSequence};
use do_types::capability::{EngineInfo, EngineKind, MetadataKind, ResourceLimits, SamplePrecision};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::inspect::{AlphaMode, FrameInfo, ImageInfo, MetadataBlock};
use do_vips::ffi::BandFormat;
use do_vips::Image;
use std::path::Path;

/// SPDX licence of libvips as bundled.
pub const LIBVIPS_LICENSE: &str = "LGPL-2.1-or-later";

/// One libvips loader nickname plus the format it reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Kind {
    format: Format,
    /// libvips operation nickname (`openexrload`, `jp2kload`).
    operation: &'static str,
    /// Human-readable engine name for [`EngineInfo::name`].
    engine_name: &'static str,
    /// The library inside the bundle that actually does the work.
    library: &'static str,
}

const EXR: Kind = Kind {
    format: Format::Exr,
    operation: "openexrload",
    engine_name: "libvips (openexrload)",
    library: "OpenEXR",
};

const JP2: Kind = Kind {
    format: Format::Jp2,
    operation: "jp2kload",
    engine_name: "libvips (jp2kload)",
    library: "OpenJPEG",
};

/// The shared body of both adapters.
#[derive(Debug, Clone)]
struct VipsOptionalDecoder {
    ctx: CodecContext,
    kind: Kind,
}

impl VipsOptionalDecoder {
    fn probe(&self) -> EngineInfo {
        let base = |version: String, available, reason, path| EngineInfo {
            id: EngineId::Libvips,
            name: self.kind.engine_name.to_string(),
            version,
            kind: EngineKind::InProcess,
            license: LIBVIPS_LICENSE.to_string(),
            available,
            unavailable_reason: reason,
            path,
        };
        match self.ctx.vips() {
            Ok(v) if v.has_operation(self.kind.operation) => base(
                v.version_string(),
                true,
                None,
                Some(v.library_path().display().to_string()),
            ),
            Ok(v) => base(
                v.version_string(),
                false,
                Some(format!(
                    "this libvips build has no '{}' operation ({} was not compiled in)",
                    self.kind.operation, self.kind.library
                )),
                Some(v.library_path().display().to_string()),
            ),
            Err(e) => base(
                String::new(),
                false,
                Some(format!(
                    "libvips could not be loaded from {}: {}",
                    self.ctx.native_bin_dir.display(),
                    e.message
                )),
                None,
            ),
        }
    }

    /// Open the header. libvips loaders are lazy: this reads the container's header and
    /// allocates no pixel buffer, which is what makes the limit check below meaningful.
    fn load(&self, path: &Path) -> DoResult<Image> {
        let vips = self.ctx.vips()?;
        if !vips.has_operation(self.kind.operation) {
            return Err(DoError::new(
                ErrorCode::UnsupportedByEngine,
                format!(
                    "this libvips build has no '{}' operation",
                    self.kind.operation
                ),
            )
            .with_detail(format!("libvips {}", vips.version_string()))
            .with_suggestion("Re-run scripts/fetch-native.ps1 to install the full bundle"));
        }
        vips.image_from_file(path, "")
    }

    /// Bytes per stored sample, for the pre-allocation check.
    fn bytes_per_sample(img: &Image) -> u64 {
        match img.format() {
            BandFormat::UChar | BandFormat::Char => 1,
            BandFormat::UShort | BandFormat::Short => 2,
            _ => 4,
        }
    }

    /// The precision to report: what actually survived the loader, not libvips' working
    /// band format.
    fn precision(&self, img: &Image) -> DoResult<SamplePrecision> {
        let stored = vips_util::precision_of(img.format())?;
        if self.kind.format == Format::Exr && img.format() == BandFormat::Float {
            // libvips reads OpenEXR through the IlmImf C API's half-based `ImfRgba`, so
            // the values in this float buffer carry 16-bit-float precision at best. See
            // the module documentation for the measurement.
            return Ok(SamplePrecision::Float16);
        }
        if self.kind.format == Format::Jp2 {
            // `bits-per-sample` is what the codestream declares; libvips widens 12-bit
            // data into `ushort` without saying so anywhere else.
            return Ok(match img.get_int(vips_util::fields::BITS_PER_SAMPLE) {
                Some(1) => SamplePrecision::Int1,
                Some(2) => SamplePrecision::Int2,
                Some(4) => SamplePrecision::Int4,
                Some(8) => SamplePrecision::Int8,
                Some(10) => SamplePrecision::Int10,
                Some(12) => SamplePrecision::Int12,
                Some(16) => SamplePrecision::Int16,
                _ => stored,
            });
        }
        Ok(stored)
    }

    fn describe(&self, path: &Path, img: &Image) -> DoResult<ImageInfo> {
        let (digest, size) = file_digest_and_size(path)?;
        let blobs = vips_util::metadata_of(img);
        let mut metadata = Vec::new();
        for (kind, b) in [
            (MetadataKind::Icc, blobs.icc.as_ref()),
            (MetadataKind::Exif, blobs.exif.as_ref()),
            (MetadataKind::Xmp, blobs.xmp.as_ref()),
            (MetadataKind::Iptc, blobs.iptc.as_ref()),
        ] {
            if let Some(v) = b {
                metadata.push(MetadataBlock {
                    kind,
                    bytes: v.len() as u32,
                    preview: Vec::new(),
                });
            }
        }

        let bands = img.bands();
        let model = vips_util::model_of(img.interpretation(), bands, img.has_alpha())?;
        let precision = self.precision(img)?;
        let mut warnings = Vec::new();
        let mut variant;

        match self.kind.format {
            Format::Exr => {
                variant = format!("OpenEXR, {bands} bands, half-precision float samples");
                warnings.push(
                    "libvips' openexrload always returns four float bands and does not report \
                     the file's own channel list, so whether this EXR carried an A channel \
                     cannot be stated from here"
                        .to_string(),
                );
                warnings.push(
                    "libvips reads OpenEXR through the IlmImf C interface, whose pixel type \
                     is four `half` values: a FLOAT-channel EXR is rounded to 16-bit float \
                     on load, so these samples are not the file's full 32-bit precision"
                        .to_string(),
                );
                if img.format() != BandFormat::Float {
                    warnings.push(format!(
                        "unexpected band format {:?} from openexrload",
                        img.format()
                    ));
                }
            }
            Format::Jp2 => {
                let levels = img.n_pages().max(1);
                variant = format!(
                    "JPEG 2000, {bands} bands, {} bit",
                    img.get_int(vips_util::fields::BITS_PER_SAMPLE).unwrap_or(8)
                );
                if levels > 1 {
                    variant.push_str(&format!(", {levels} resolution levels"));
                    warnings.push(format!(
                        "libvips reports {levels} 'pages' for this file; they are the \
                         codestream's resolution levels, not separate images, so one frame is \
                         reported"
                    ));
                }
            }
            other => {
                return Err(DoError::internal(format!(
                    "decode_vips_optional was built for {other:?}"
                )))
            }
        }

        let alpha = if self.kind.format == Format::Exr {
            // Honest: four bands always come back, and the file's channel list is not
            // visible through libvips.
            AlphaMode::Unknown
        } else if img.has_alpha() {
            AlphaMode::Straight
        } else {
            AlphaMode::None
        };

        Ok(ImageInfo {
            format: self.kind.format,
            variant,
            inspected_by: EngineId::Libvips,
            width: img.width().max(0) as u32,
            height: img.height().max(0) as u32,
            orientation: vips_util::orientation_of(img),
            density: vips_util::density_of(img),
            pixel_model: model,
            channels: bands.clamp(1, 4) as u8,
            precision,
            alpha,
            icc: blobs.icc.as_deref().map(icc_summary),
            cicp: None,
            chroma: None,
            progressive: false,
            frames: vec![FrameInfo {
                index: 0,
                width: img.width().max(0) as u32,
                height: img.height().max(0) as u32,
                x: 0,
                y: 0,
                duration_ms: None,
                disposal: None,
                blend: None,
            }],
            is_animation: false,
            loop_count: None,
            layers: None,
            // EXR is scene-referred linear float, which is HDR-capable, but neither loader
            // reports a transfer function or a mastering peak, so nothing is signalled.
            hdr_signaled: false,
            file_size: size,
            file_digest: digest,
            metadata,
            jxl_reconstruction_eligible: false,
            warnings,
        })
    }

    fn inspect(&self, path: &Path, limits: &ResourceLimits) -> DoResult<ImageInfo> {
        require_magic(path, self.kind.format)?;
        let img = self.load(path)?;
        limits::check_dimensions(
            img.width().max(0) as u64,
            img.height().max(0) as u64,
            limits,
        )?;
        let info = self.describe(path, &img)?;
        for m in &info.metadata {
            limits::check_metadata_bytes(
                m.bytes as u64,
                limits,
                &format!("{} metadata block", self.kind.format.display_name()),
            )?;
        }
        Ok(info)
    }

    fn decode(
        &self,
        path: &Path,
        frame: FrameSelection,
        limits: &ResourceLimits,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Decoded> {
        require_magic(path, self.kind.format)?;
        check_cancel(cancel)?;
        // These containers hold exactly one image here (see the module docs on JP2
        // resolution levels), so any selection other than index 0 is out of range.
        frame.resolve(1)?;

        let img = self.load(path)?;
        // The limit check happens on the *header's* geometry, before `to_memory` below
        // asks libvips for any samples.
        limits::check_still(
            img.width().max(0) as u64,
            img.height().max(0) as u64,
            img.bands().max(1) as u64,
            Self::bytes_per_sample(&img),
            limits,
        )?;
        let info = self.describe(path, &img)?;
        let metadata = vips_util::metadata_of(&img);

        check_cancel(cancel)?;
        let precision = self.precision(&img)?;
        let raster: Raster = vips_util::image_to_raster(&img, Some(precision))?;

        let mut notes = Vec::new();
        notes.push(format!(
            "decoded by libvips '{}' at {} precision",
            self.kind.operation,
            match img.format() {
                BandFormat::Float => "32-bit float",
                BandFormat::UShort => "16-bit",
                _ => "8-bit",
            }
        ));
        match self.kind.format {
            Format::Exr => {
                notes.push(
                    "LOSSY ON LOAD: libvips reads OpenEXR through the IlmImf C interface \
                     (`ImfRgba`, four `half` values), so a FLOAT-channel EXR is rounded to \
                     16-bit float before it reaches this crate. The samples sit in an f32 \
                     buffer but carry 16-bit float precision, which is what the reported \
                     precision says."
                        .to_string(),
                );
                notes.push(
                    "openexrload returns four bands regardless of the file's channel list; \
                     the alpha channel is reported as 'association unknown'"
                        .to_string(),
                );
            }
            Format::Jp2 => {
                let levels = img.n_pages().max(1);
                if levels > 1 {
                    notes.push(format!(
                        "the codestream carries {levels} resolution levels; the full-resolution \
                         level was decoded and no lower level was substituted"
                    ));
                }
            }
            _ => {}
        }
        for w in &info.warnings {
            notes.push(w.clone());
        }

        Ok(Decoded {
            sequence: RasterSequence {
                canvas_width: raster.width,
                canvas_height: raster.height,
                frames: vec![raster],
                is_animation: false,
                loop_count: 0,
            },
            info,
            metadata,
            decoded_by: EngineId::Libvips,
            source_jpeg: None,
            notes,
        })
    }
}

/// OpenEXR decoder (libvips `openexrload`, decode-only).
#[derive(Debug, Clone)]
pub struct ExrDecoder(VipsOptionalDecoder);

impl ExrDecoder {
    /// Build against an installation.
    pub fn new(ctx: &CodecContext) -> Self {
        Self(VipsOptionalDecoder {
            ctx: ctx.clone(),
            kind: EXR,
        })
    }
    /// Build against the discovered native bundle.
    pub fn discover() -> Self {
        Self::new(&CodecContext::discover_or_empty())
    }
}

impl Default for ExrDecoder {
    fn default() -> Self {
        Self::discover()
    }
}

/// JPEG 2000 decoder (libvips `jp2kload`, decode-only).
#[derive(Debug, Clone)]
pub struct Jp2Decoder(VipsOptionalDecoder);

impl Jp2Decoder {
    /// Build against an installation.
    pub fn new(ctx: &CodecContext) -> Self {
        Self(VipsOptionalDecoder {
            ctx: ctx.clone(),
            kind: JP2,
        })
    }
    /// Build against the discovered native bundle.
    pub fn discover() -> Self {
        Self::new(&CodecContext::discover_or_empty())
    }
}

impl Default for Jp2Decoder {
    fn default() -> Self {
        Self::discover()
    }
}

macro_rules! forward_decoder {
    ($t:ty) => {
        impl Decoder for $t {
            fn probe(&self) -> EngineInfo {
                self.0.probe()
            }
            fn inspect(&self, path: &Path, limits: &ResourceLimits) -> DoResult<ImageInfo> {
                self.0.inspect(path, limits)
            }
            fn decode(
                &self,
                path: &Path,
                frame: FrameSelection,
                limits: &ResourceLimits,
                cancel: &dyn Fn() -> bool,
            ) -> DoResult<Decoded> {
                self.0.decode(path, frame, limits, cancel)
            }
        }
    };
}

forward_decoder!(ExrDecoder);
forward_decoder!(Jp2Decoder);

/// Write a minimal uncompressed scanline OpenEXR file.
///
/// The corpus in `fixtures/generated` has **no `.exr`**, and nothing in this installation
/// can produce one: `heifsave`/`magicksave` have no EXR encode delegate
/// (`NoEncodeDelegateForThisImageFormat 'EXR'`), libvips has no `exrsave`, and no linked
/// Rust crate writes EXR. So the test input is built here from the OpenEXR file-format
/// specification: magic `0x01312f76`, version 2, the eight required header attributes,
/// `NO_COMPRESSION`, one scanline per chunk, and channels stored in alphabetical order
/// (`B`, `G`, `R`). `openexrload` reads the result, which is what makes the EXR path
/// testable at all.
///
/// It is a real encoder for a real (if minimal) file, not a stub: nothing about the decode
/// path is faked, and the samples written here are the samples asserted on the way back.
#[doc(hidden)]
pub fn write_minimal_exr(width: u32, height: u32, rgb: impl Fn(u32, u32) -> [f32; 3]) -> Vec<u8> {
    fn attr(out: &mut Vec<u8>, name: &str, typ: &str, data: &[u8]) {
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        out.extend_from_slice(typ.as_bytes());
        out.push(0);
        out.extend_from_slice(&(data.len() as i32).to_le_bytes());
        out.extend_from_slice(data);
    }

    let mut header = Vec::new();
    // channels: alphabetical, FLOAT (2), pLinear 0, 3 reserved bytes, x/y sampling 1.
    let mut chlist = Vec::new();
    for name in ["B", "G", "R"] {
        chlist.extend_from_slice(name.as_bytes());
        chlist.push(0);
        chlist.extend_from_slice(&2i32.to_le_bytes());
        chlist.extend_from_slice(&[0u8; 4]);
        chlist.extend_from_slice(&1i32.to_le_bytes());
        chlist.extend_from_slice(&1i32.to_le_bytes());
    }
    chlist.push(0);
    attr(&mut header, "channels", "chlist", &chlist);
    attr(&mut header, "compression", "compression", &[0]);
    let mut window = Vec::new();
    for v in [0i32, 0, width as i32 - 1, height as i32 - 1] {
        window.extend_from_slice(&v.to_le_bytes());
    }
    attr(&mut header, "dataWindow", "box2i", &window);
    attr(&mut header, "displayWindow", "box2i", &window);
    attr(&mut header, "lineOrder", "lineOrder", &[0]);
    attr(
        &mut header,
        "pixelAspectRatio",
        "float",
        &1.0f32.to_le_bytes(),
    );
    let mut centre = Vec::new();
    centre.extend_from_slice(&0.0f32.to_le_bytes());
    centre.extend_from_slice(&0.0f32.to_le_bytes());
    attr(&mut header, "screenWindowCenter", "v2f", &centre);
    attr(
        &mut header,
        "screenWindowWidth",
        "float",
        &1.0f32.to_le_bytes(),
    );
    header.push(0);

    let mut blocks: Vec<Vec<u8>> = Vec::with_capacity(height as usize);
    for y in 0..height {
        let mut row = Vec::with_capacity(width as usize * 12);
        for ch in 0..3usize {
            for x in 0..width {
                // Channels are stored B, G, R; `rgb` returns R, G, B.
                let v = rgb(x, y)[2 - ch];
                row.extend_from_slice(&v.to_le_bytes());
            }
        }
        blocks.push(row);
    }

    let mut out = Vec::new();
    out.extend_from_slice(&0x01312f76u32.to_le_bytes());
    out.extend_from_slice(&2i32.to_le_bytes());
    out.extend_from_slice(&header);
    let base = out.len() + 8 * height as usize;
    let mut pos = base as u64;
    for b in &blocks {
        out.extend_from_slice(&pos.to_le_bytes());
        pos += 8 + b.len() as u64;
    }
    for (y, b) in blocks.iter().enumerate() {
        out.extend_from_slice(&(y as i32).to_le_bytes());
        out.extend_from_slice(&(b.len() as i32).to_le_bytes());
        out.extend_from_slice(b);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::never_cancel;
    use do_raster::Samples;
    use do_types::capability::PixelModel;
    use std::path::PathBuf;

    fn ctx() -> CodecContext {
        CodecContext::discover_or_empty()
    }

    fn have(op: &str) -> bool {
        ctx()
            .vips_opt()
            .map(|v| v.has_operation(op))
            .unwrap_or(false)
    }

    fn fixtures() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/generated")
            .canonicalize()
            .expect("fixtures directory")
    }

    /// The reference EXR every EXR test uses: 8×4, R ramps across x, G ramps down y,
    /// B constant 0.25.
    fn reference_exr() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("reference.exr");
        let bytes = write_minimal_exr(8, 4, |x, y| [x as f32 / 7.0, y as f32 / 3.0, 0.25]);
        std::fs::write(&p, bytes).unwrap();
        (dir, p)
    }

    #[test]
    fn the_loader_nicknames_are_the_ones_libvips_actually_has() {
        // The whole point of this module's existence: `exrload` does not exist.
        if let Some(v) = ctx().vips_opt() {
            assert!(
                v.has_operation("openexrload"),
                "openexrload must be present"
            );
            assert!(
                !v.has_operation("exrload"),
                "there is no 'exrload' nickname"
            );
            assert!(v.has_operation("jp2kload"));
        }
    }

    #[test]
    fn probe_tracks_the_processs_real_libvips() {
        // libvips is a process-wide singleton: `Vips::load` returns the already-loaded
        // instance whatever directory it is handed, so a bogus bundle path cannot force
        // an "unavailable" answer. `available` must follow the process, and an
        // unavailable answer must always carry a reason.
        for p in [
            ExrDecoder::new(&CodecContext::new("Z:/no/such/dir")).probe(),
            Jp2Decoder::new(&CodecContext::new("Z:/no/such/dir")).probe(),
        ] {
            assert_eq!(p.id, EngineId::Libvips);
            match do_vips::Vips::get() {
                Some(v) => {
                    assert!(p.available);
                    assert_eq!(p.version, v.version_string());
                    assert!(p.path.is_some());
                }
                None => {
                    assert!(!p.available);
                    assert!(p.unavailable_reason.unwrap().contains("libvips"));
                }
            }
        }
    }

    #[test]
    fn the_synthesised_exr_is_a_file_openexr_accepts() {
        if !have("openexrload") {
            eprintln!("skipped: libvips openexrload is not available");
            return;
        }
        let (_d, p) = reference_exr();
        let info = ExrDecoder::discover()
            .inspect(&p, &ResourceLimits::default())
            .expect("openexrload must read a spec-conformant uncompressed EXR");
        assert_eq!(info.format, Format::Exr);
        assert_eq!((info.width, info.height), (8, 4));
        // Not Float32: see the module docs — libvips half-based OpenEXR C interface is
        // the reason, and claiming 32 bits here would overstate the decode.
        assert_eq!(info.precision, SamplePrecision::Float16);
    }

    #[test]
    fn exr_samples_come_back_as_written() {
        if !have("openexrload") {
            eprintln!("skipped: libvips openexrload is not available");
            return;
        }
        let (_d, p) = reference_exr();
        let d = ExrDecoder::discover()
            .decode(
                &p,
                FrameSelection::All,
                &ResourceLimits::default(),
                &never_cancel(),
            )
            .unwrap();
        assert_eq!(d.decoded_by, EngineId::Libvips);
        let r = d.first().unwrap();
        assert_eq!((r.width, r.height), (8, 4));
        assert_eq!(r.source_precision, SamplePrecision::Float16);
        let Samples::F32(v) = &r.samples else {
            panic!(
                "EXR must decode to float samples, got {:?}",
                r.samples.format()
            );
        };
        let ch = r.channels as usize;
        // Half carries 10 explicit mantissa bits, so a value below 1.0 is exact to
        // roughly 1e-4. 6e-4 is comfortably above that and far below any real decode
        // error, so this still catches a wrong channel order or a shifted row.
        const HALF_EPS: f32 = 6e-4;
        for y in 0..4u32 {
            for x in 0..8u32 {
                let i = (y as usize * 8 + x as usize) * ch;
                assert!(
                    (v[i] - x as f32 / 7.0).abs() < HALF_EPS,
                    "R at {x},{y}: {} != {}",
                    v[i],
                    x as f32 / 7.0
                );
                assert!((v[i + 1] - y as f32 / 3.0).abs() < HALF_EPS, "G at {x},{y}");
                // 0.25 is exactly representable in half, so this one must be exact.
                assert_eq!(v[i + 2], 0.25, "B at {x},{y}");
            }
        }
        assert!(
            d.notes.iter().any(|n| n.contains("16-bit float")),
            "the half-precision rounding must be reported: {:?}",
            d.notes
        );
    }

    #[test]
    fn the_half_rounding_is_measured_not_assumed() {
        if !have("openexrload") {
            eprintln!("skipped: libvips openexrload is not available");
            return;
        }
        // 1/7 declared as a FLOAT channel comes back as the nearest `half`. If a future
        // libvips switched to the C++ interface this test fails and the documentation,
        // the reported precision and the notes all have to change together.
        let (_d, p) = reference_exr();
        let d = ExrDecoder::discover()
            .decode(
                &p,
                FrameSelection::All,
                &ResourceLimits::default(),
                &never_cancel(),
            )
            .unwrap();
        let r = d.first().unwrap();
        let Samples::F32(v) = &r.samples else {
            panic!("float samples expected")
        };
        let ch = r.channels as usize;
        let got = v[ch]; // R at x = 1
        assert_ne!(
            got,
            1.0f32 / 7.0,
            "openexrload returned full float precision; the half-rounding note is now wrong"
        );
        assert!(
            (got - 0.142_822_27).abs() < 1e-7,
            "expected the nearest half to 1/7 (0.14282227), got {got}"
        );
    }

    #[test]
    fn exr_alpha_presence_is_reported_as_unknown_not_asserted() {
        if !have("openexrload") {
            eprintln!("skipped: libvips openexrload is not available");
            return;
        }
        let (_d, p) = reference_exr();
        let info = ExrDecoder::discover()
            .inspect(&p, &ResourceLimits::default())
            .unwrap();
        // The file has R, G, B and no A, but openexrload hands back four bands.
        assert_eq!(info.channels, 4);
        assert_eq!(info.alpha, AlphaMode::Unknown);
        assert!(
            info.warnings.iter().any(|w| w.contains("channel list")),
            "the four-band behaviour must be stated: {:?}",
            info.warnings
        );
    }

    #[test]
    fn a_dimension_over_the_limit_is_refused_before_any_samples_are_read() {
        if !have("openexrload") {
            eprintln!("skipped: libvips openexrload is not available");
            return;
        }
        let (_d, p) = reference_exr();
        let tight = ResourceLimits {
            max_dimension: 4,
            ..Default::default()
        };
        let e = ExrDecoder::discover()
            .decode(&p, FrameSelection::All, &tight, &never_cancel())
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::LimitExceeded);
    }

    #[test]
    fn a_truncated_exr_is_an_error_not_a_panic() {
        if !have("openexrload") {
            eprintln!("skipped: libvips openexrload is not available");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("truncated.exr");
        let full = write_minimal_exr(8, 4, |_, _| [0.5, 0.5, 0.5]);
        std::fs::write(&p, &full[..full.len() / 3]).unwrap();
        let e = ExrDecoder::discover()
            .decode(
                &p,
                FrameSelection::All,
                &ResourceLimits::default(),
                &never_cancel(),
            )
            .unwrap_err();
        assert!(
            matches!(
                e.code,
                ErrorCode::MalformedInput | ErrorCode::UnrecognizedInput | ErrorCode::Io
            ),
            "unexpected code {:?}: {}",
            e.code,
            e.message
        );
    }

    #[test]
    fn jp2_is_described_and_decoded_from_the_corpus() {
        if !have("jp2kload") {
            eprintln!("skipped: libvips jp2kload is not available");
            return;
        }
        let p = fixtures().join("jp2_rgb.jp2");
        let d = Jp2Decoder::discover();
        let info = d.inspect(&p, &ResourceLimits::default()).unwrap();
        assert_eq!(info.format, Format::Jp2);
        assert_eq!((info.width, info.height), (320, 240));
        assert_eq!(info.pixel_model, PixelModel::Rgb);
        assert_eq!(info.precision, SamplePrecision::Int8);

        let dec = d
            .decode(
                &p,
                FrameSelection::All,
                &ResourceLimits::default(),
                &never_cancel(),
            )
            .unwrap();
        let r = dec.first().unwrap();
        assert_eq!((r.width, r.height), (320, 240));
        assert!(matches!(r.samples, Samples::U8(_)));
    }

    #[test]
    fn jp2_resolution_levels_are_never_reported_as_pages() {
        if !have("jp2kload") {
            eprintln!("skipped: libvips jp2kload is not available");
            return;
        }
        let p = fixtures().join("jp2_rgb.jp2");
        let info = Jp2Decoder::discover()
            .inspect(&p, &ResourceLimits::default())
            .unwrap();
        assert_eq!(
            info.frames.len(),
            1,
            "libvips reports resolution levels through n-pages; they are not images"
        );
        assert!(!info.is_animation);
        assert!(
            info.warnings
                .iter()
                .any(|w| w.contains("resolution levels"))
                || info.variant.contains("resolution levels"),
            "the reduction levels must be stated somewhere: {:?} / {}",
            info.warnings,
            info.variant
        );
        // And selecting frame 1 is out of range rather than silently giving a half-size copy.
        let e = Jp2Decoder::discover()
            .decode(
                &p,
                FrameSelection::Index(1),
                &ResourceLimits::default(),
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::ParameterOutOfRange);
    }

    #[test]
    fn a_file_of_the_wrong_format_is_refused_by_magic() {
        let p = fixtures().join("noise_rgb_512.png");
        let e = Jp2Decoder::discover()
            .inspect(&p, &ResourceLimits::default())
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::UnrecognizedInput);
        let e = ExrDecoder::discover()
            .inspect(&p, &ResourceLimits::default())
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::UnrecognizedInput);
    }
}
