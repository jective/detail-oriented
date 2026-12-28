//! HEIF/HEIC decoding through the bundled `heif-info` / `heif-dec` helpers
//! ([`EngineId::LibheifHelper`]).
//!
//! # Why a helper and not libvips
//!
//! The bundled libvips 8.18.6 *recognises* HEIC — `heifload` reads the header and reports
//! `heif-compression: hevc` — but it has **no HEVC decoder**: asking it for pixels fails
//! with `error in tile 0 x 0` and produces no output (verified against a file written by
//! this build's `heif-enc`). HEVC decoding therefore goes through `heif-dec`, which is
//! linked against libde265 1.1.2. HEIF files carrying AV1 (`.avif`) belong to
//! [`crate::decode_avif`]; this adapter reports them and refuses, rather than pretending.
//!
//! # What is decoded
//!
//! **Still images only.** A HEIF that holds several images (a burst) is reported honestly:
//! [`Decoder::inspect`] lists every item it finds, and [`Decoder::decode`] decodes the
//! **primary** item and says so in [`Decoded::notes`] — it never silently returns "the
//! first image" as if it were the whole file. Auxiliary images (depth maps, and any
//! non-primary item) are reported as unsupported variants in
//! [`do_types::inspect::ImageInfo::warnings`].
//!
//! # Interchange
//!
//! `heif-dec` writes PNG — 8-bit for 8-bit sources, 16-bit for 9–16-bit sources — which
//! [`crate::png_io`] reads at native precision. `--with-exif --skip-exif-offset` produces
//! a clean TIFF-structured Exif sidecar (no HEIF 4-byte offset header, no JPEG `Exif\0\0`
//! prefix), and `--with-xmp` an XMP sidecar; the ICC profile arrives inside the PNG's
//! `iCCP` chunk.
//!
//! Verified against `libheif 1.23.4` (x265 4.1 encoder plugin, libde265 1.1.2 decoder).

use crate::api::{check_cancel, Decoded, Decoder, FrameSelection};
use crate::context::{helpers, CodecContext};
use crate::decode_avif::{file_digest_and_size, require_magic};
use crate::helper::{probe_version, HelperSpec};
use crate::limits;
use crate::pixels;
use crate::png_io;
use do_raster::Raster;
use do_types::capability::{EngineInfo, EngineKind, MetadataKind, PixelModel, ResourceLimits};
use do_types::color::Cicp;
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::inspect::{AlphaMode, ChromaSubsampling, FrameInfo, ImageInfo, MetadataBlock};
use std::path::Path;

/// SPDX licence of libheif as bundled (see ADR 0002 for the gating story).
pub const LIBHEIF_LICENSE: &str = "LGPL-3.0-or-later AND GPL-2.0-or-later";

/// HEIF decoder adapter.
#[derive(Debug, Clone)]
pub struct HeifDecoder {
    ctx: CodecContext,
}

impl HeifDecoder {
    /// Build against an explicit context.
    pub fn new(ctx: CodecContext) -> Self {
        Self { ctx }
    }
    /// Build against the discovered native bundle.
    pub fn discover() -> Self {
        Self::new(CodecContext::discover_or_empty())
    }
    /// The context this adapter uses.
    pub fn context(&self) -> &CodecContext {
        &self.ctx
    }
}

impl Default for HeifDecoder {
    fn default() -> Self {
        Self::discover()
    }
}

// ---------------------------------------------------------------------------------------
// `heif-info` parsing
// ---------------------------------------------------------------------------------------

/// One item as `heif-info` describes it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HeifItem {
    /// `item_ID` from the container.
    pub id: u32,
    /// Stored width.
    pub width: u32,
    /// Stored height.
    pub height: u32,
    /// True for the item named by the `pitm` box.
    pub primary: bool,
    /// `YCbCr`, `RGB` or `monochrome`, as printed.
    pub colorspace: String,
    /// `4:2:0` / `4:2:2` / `4:4:4`, when the colour space has chroma planes.
    pub chroma: Option<String>,
    /// Bits per sample.
    pub bit_depth: u8,
    /// True when the item has an alpha auxiliary image.
    pub alpha: bool,
    /// True when the item has a depth auxiliary image.
    pub depth: bool,
    /// Colour profile kind as printed (`nclx`, `prof`, `no`).
    pub color_profile: Option<String>,
    /// CICP code points, when an `nclx` profile is present.
    pub cicp: Option<Cicp>,
    /// Metadata items as `(name, bytes)`, e.g. `("Exif", 30)`.
    pub metadata: Vec<(String, u32)>,
    /// Transformation properties as printed (`crop: …`, `rotation: …`, `mirror: …`).
    pub transformations: Vec<String>,
    /// Coding of this item (`hvc1`, `av01`, …) from the `iinf`/`infe` boxes.
    pub coding: Option<String>,
}

impl HeifItem {
    /// Chroma subsampling implied by the printed colour space.
    pub fn chroma_subsampling(&self) -> Option<ChromaSubsampling> {
        if self.colorspace == "monochrome" {
            return Some(ChromaSubsampling::Mono);
        }
        match self.chroma.as_deref() {
            Some("4:4:4") => Some(ChromaSubsampling::Yuv444),
            Some("4:2:2") => Some(ChromaSubsampling::Yuv422),
            Some("4:2:0") => Some(ChromaSubsampling::Yuv420),
            _ => None,
        }
    }

    /// Channels the decoded raster will carry.
    pub fn decoded_channels(&self) -> u8 {
        let base = if self.colorspace == "monochrome" {
            1
        } else {
            3
        };
        base + u8::from(self.alpha)
    }

    /// Pixel model as coded.
    pub fn pixel_model(&self) -> PixelModel {
        match self.colorspace.as_str() {
            "monochrome" => {
                if self.alpha {
                    PixelModel::GrayAlpha
                } else {
                    PixelModel::Gray
                }
            }
            "RGB" => {
                if self.alpha {
                    PixelModel::Rgba
                } else {
                    PixelModel::Rgb
                }
            }
            _ => PixelModel::Ycbcr,
        }
    }

    /// Human-readable coding name.
    pub fn coding_name(&self) -> &str {
        match self.coding.as_deref() {
            Some("hvc1") | Some("hev1") => "HEVC",
            Some("av01") => "AV1",
            Some("avc1") => "AVC",
            Some("vvc1") | Some("vvi1") => "VVC",
            Some("j2k1") => "JPEG 2000",
            Some("jpeg") => "JPEG",
            Some("unci") => "uncompressed",
            Some(other) => other,
            None => "unknown",
        }
    }
}

/// Everything `heif-info` states about a file.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HeifFileInfo {
    /// `MIME type:` line.
    pub mime: String,
    /// `main brand:` line.
    pub main_brand: String,
    /// `compatible brands:` line, split on commas.
    pub compatible_brands: Vec<String>,
    /// Every image item, in the order printed.
    pub items: Vec<HeifItem>,
}

impl HeifFileInfo {
    /// The primary item, or the first one when the container names none.
    pub fn primary(&self) -> DoResult<&HeifItem> {
        self.items
            .iter()
            .find(|i| i.primary)
            .or_else(|| self.items.first())
            .ok_or_else(|| {
                DoError::new(
                    ErrorCode::MalformedInput,
                    "heif-info found no image item in this file",
                )
            })
    }
}

fn parse_cicp_number(v: &str) -> Option<u8> {
    v.split_whitespace().next()?.parse().ok()
}

/// Parse `heif-info <file>` output.
pub fn parse_heif_info(text: &str) -> DoResult<HeifFileInfo> {
    let mut out = HeifFileInfo::default();
    let mut cur: Option<HeifItem> = None;
    // Which sub-list the indented lines currently belong to.
    let mut section = "";
    let (mut p, mut t, mut m, mut fr) = (None, None, None, None);

    let flush = |cur: &mut Option<HeifItem>,
                 out: &mut HeifFileInfo,
                 p: &mut Option<u8>,
                 t: &mut Option<u8>,
                 m: &mut Option<u8>,
                 fr: &mut Option<bool>| {
        if let Some(mut item) = cur.take() {
            if let (Some(pp), Some(tt), Some(mm)) = (*p, *t, *m) {
                item.cicp = Some(Cicp {
                    primaries: pp,
                    transfer: tt,
                    matrix: mm,
                    full_range: fr.unwrap_or(true),
                });
            }
            out.items.push(item);
        }
        *p = None;
        *t = None;
        *m = None;
        *fr = None;
    };

    for raw in text.lines() {
        let line = raw.trim_end();
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(v) = trimmed.strip_prefix("MIME type:") {
            out.mime = v.trim().to_owned();
            continue;
        }
        if let Some(v) = trimmed.strip_prefix("main brand:") {
            out.main_brand = v.trim().to_owned();
            continue;
        }
        if let Some(v) = trimmed.strip_prefix("compatible brands:") {
            out.compatible_brands = v.split(',').map(|s| s.trim().to_owned()).collect();
            continue;
        }
        if let Some(v) = trimmed.strip_prefix("image:") {
            flush(&mut cur, &mut out, &mut p, &mut t, &mut m, &mut fr);
            section = "";
            let mut item = HeifItem::default();
            // `512x512 (id=1), primary`
            let v = v.trim();
            let dims = v.split_whitespace().next().unwrap_or_default();
            if let Some((w, h)) = dims.split_once('x') {
                item.width = w.parse().unwrap_or(0);
                item.height = h.parse().unwrap_or(0);
            }
            if let Some(rest) = v.split_once("id=") {
                item.id = rest
                    .1
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<String>()
                    .parse()
                    .unwrap_or(0);
            }
            item.primary = v.contains("primary");
            cur = Some(item);
            continue;
        }
        // Section headers are unindented.
        if !line.starts_with(' ') && trimmed.ends_with(':') {
            section = match trimmed {
                "metadata:" => "metadata",
                "transformations:" => "transformations",
                _ => "",
            };
            continue;
        }
        let Some(item) = cur.as_mut() else { continue };
        if let Some(v) = trimmed.strip_prefix("colorspace:") {
            let v = v.trim();
            match v.split_once(',') {
                Some((cs, ch)) => {
                    item.colorspace = cs.trim().to_owned();
                    item.chroma = Some(ch.trim().to_owned());
                }
                None => item.colorspace = v.to_owned(),
            }
        } else if let Some(v) = trimmed.strip_prefix("bit depth:") {
            item.bit_depth = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = trimmed.strip_prefix("color profile:") {
            item.color_profile = Some(v.trim().to_owned());
        } else if let Some(v) = trimmed.strip_prefix("colour primaries:") {
            p = parse_cicp_number(v.trim());
        } else if let Some(v) = trimmed.strip_prefix("transfer characteristics:") {
            t = parse_cicp_number(v.trim());
        } else if let Some(v) = trimmed.strip_prefix("matrix coefficients:") {
            m = parse_cicp_number(v.trim());
        } else if let Some(v) = trimmed.strip_prefix("full range flag:") {
            fr = parse_cicp_number(v.trim()).map(|n| n != 0);
        } else if let Some(v) = trimmed.strip_prefix("alpha channel:") {
            item.alpha = v.trim().starts_with("yes");
        } else if let Some(v) = trimmed.strip_prefix("depth channel:") {
            item.depth = v.trim().starts_with("yes");
        } else if section == "metadata" && trimmed != "none" {
            // `Exif: 30 bytes`
            if let Some((name, rest)) = trimmed.split_once(':') {
                let bytes = rest
                    .split_whitespace()
                    .next()
                    .and_then(|n| n.parse::<u32>().ok())
                    .unwrap_or(0);
                item.metadata.push((name.trim().to_owned(), bytes));
            }
        } else if section == "transformations" && trimmed != "none" {
            item.transformations.push(trimmed.to_owned());
        }
    }
    flush(&mut cur, &mut out, &mut p, &mut t, &mut m, &mut fr);

    if out.items.is_empty() {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            "heif-info reported no image item",
        )
        .with_detail(text.to_owned()));
    }
    Ok(out)
}

/// Extract `item_ID → item_type` and the primary item id from `heif-info -d` box dump.
pub fn parse_box_dump(text: &str) -> (Vec<(u32, String)>, Option<u32>) {
    let mut items = Vec::new();
    let mut primary = None;
    let mut in_infe = false;
    let mut in_pitm = false;
    let mut pending_id: Option<u32> = None;
    for raw in text.lines() {
        let l = raw.trim_start_matches(['|', ' ']).trim();
        if l.starts_with("Box: infe") {
            in_infe = true;
            in_pitm = false;
            pending_id = None;
            continue;
        }
        if l.starts_with("Box: pitm") {
            in_pitm = true;
            in_infe = false;
            continue;
        }
        if l.starts_with("Box: ") {
            in_infe = false;
            in_pitm = false;
            continue;
        }
        if let Some(v) = l.strip_prefix("item_ID:") {
            let id = v.trim().parse::<u32>().ok();
            if in_pitm {
                primary = id;
            } else if in_infe {
                pending_id = id;
            }
        } else if let Some(v) = l.strip_prefix("item_type:") {
            if in_infe {
                if let Some(id) = pending_id.take() {
                    items.push((id, v.trim().to_owned()));
                }
            }
        }
    }
    (items, primary)
}

// ---------------------------------------------------------------------------------------

impl HeifDecoder {
    fn info_helper(&self) -> DoResult<std::path::PathBuf> {
        // `heif-info` is part of the same bundle as `heif-dec`; when only the decoder is
        // present the file is still describable, so the failure names the missing tool.
        self.ctx.require_helper("heif-info")
    }

    fn read_info(&self, path: &Path, cancel: &dyn Fn() -> bool) -> DoResult<HeifFileInfo> {
        let exe = self.info_helper()?;
        let out = HelperSpec::new(&exe, cancel)
            .arg(path)
            .timeout(self.ctx.helper_timeout)
            .run()?;
        let mut info = parse_heif_info(&out.stdout_text())?;
        // The codec of each item lives in the `infe` boxes, which only the box dump prints.
        let dump = HelperSpec::new(&exe, cancel)
            .arg("-d")
            .arg(path)
            .timeout(self.ctx.helper_timeout)
            .run()?;
        let (codings, primary_id) = parse_box_dump(&dump.stdout_text());
        for item in &mut info.items {
            item.coding = codings
                .iter()
                .find(|(id, _)| *id == item.id)
                .map(|(_, t)| t.clone());
            if let Some(pid) = primary_id {
                item.primary = item.id == pid;
            }
        }
        Ok(info)
    }

    fn build_info(&self, path: &Path, f: &HeifFileInfo) -> DoResult<ImageInfo> {
        let it = f.primary()?;
        let (digest, size) = file_digest_and_size(path)?;
        let mut warnings = Vec::new();
        let mut metadata = Vec::new();

        for (name, bytes) in &it.metadata {
            let kind = match name.to_ascii_lowercase().as_str() {
                "exif" => MetadataKind::Exif,
                "xmp" | "mime" => MetadataKind::Xmp,
                _ => MetadataKind::NativeText,
            };
            metadata.push(MetadataBlock {
                kind,
                bytes: *bytes,
                preview: Vec::new(),
            });
        }
        if it.color_profile.as_deref() == Some("prof")
            || it.color_profile.as_deref() == Some("rICC")
        {
            metadata.push(MetadataBlock {
                kind: MetadataKind::Icc,
                bytes: 0,
                preview: vec![(
                    "note".into(),
                    "size is known only after decoding; the bytes arrive with decode()".into(),
                )],
            });
        }
        if it.cicp.is_some() {
            metadata.push(MetadataBlock {
                kind: MetadataKind::Cicp,
                bytes: 4,
                preview: Vec::new(),
            });
        }

        if f.items.len() > 1 {
            warnings.push(format!(
                "this HEIF holds {} images (id {}); only the primary item (id {}) is \
                 decoded — the others are auxiliary or burst frames and are not returned",
                f.items.len(),
                f.items
                    .iter()
                    .map(|i| i.id.to_string())
                    .collect::<Vec<_>>()
                    .join(", "),
                it.id
            ));
        }
        if it.depth {
            warnings.push(
                "a depth auxiliary image is present; this build does not decode depth maps"
                    .to_string(),
            );
        }
        for t in &it.transformations {
            warnings.push(format!(
                "the container carries a transformation property that is reported, not \
                 applied: {t}"
            ));
        }
        if !matches!(it.coding.as_deref(), Some("hvc1") | Some("hev1") | None) {
            warnings.push(format!(
                "the primary item is coded as {} ({}), which this adapter does not decode",
                it.coding_name(),
                it.coding.as_deref().unwrap_or("?")
            ));
        }

        Ok(ImageInfo {
            format: Format::Heif,
            variant: format!(
                "HEIF {} {}-bit {}{}{}, {} item(s)",
                it.coding_name(),
                it.bit_depth,
                it.colorspace,
                it.chroma
                    .as_deref()
                    .map(|c| format!(" {c}"))
                    .unwrap_or_default(),
                if it.alpha { ", alpha" } else { "" },
                f.items.len()
            ),
            inspected_by: EngineId::LibheifHelper,
            width: it.width,
            height: it.height,
            orientation: None,
            density: None,
            pixel_model: it.pixel_model(),
            channels: it.decoded_channels(),
            precision: pixels::precision_for_bits(it.bit_depth),
            alpha: if it.alpha {
                AlphaMode::Straight
            } else {
                AlphaMode::None
            },
            icc: None,
            cicp: it.cicp,
            chroma: it.chroma_subsampling(),
            progressive: false,
            frames: vec![FrameInfo {
                index: 0,
                width: it.width,
                height: it.height,
                x: 0,
                y: 0,
                duration_ms: None,
                disposal: None,
                blend: None,
            }],
            is_animation: false,
            loop_count: None,
            layers: None,
            hdr_signaled: it
                .cicp
                .map(|c| matches!(c.transfer, 16 | 18))
                .unwrap_or(false),
            file_size: size,
            file_digest: digest,
            metadata,
            jxl_reconstruction_eligible: false,
            warnings,
        })
    }
}

impl Decoder for HeifDecoder {
    fn probe(&self) -> EngineInfo {
        let path = self.ctx.helper_path(helpers::HEIF_DEC);
        match self.ctx.helper(helpers::HEIF_DEC) {
            Some(p) => EngineInfo {
                id: EngineId::LibheifHelper,
                name: "libheif helper (heif-dec, libde265)".into(),
                version: probe_version(&p, &["--version"])
                    .unwrap_or_else(|_| "unknown".to_string()),
                kind: EngineKind::HelperProcess,
                license: LIBHEIF_LICENSE.into(),
                available: true,
                unavailable_reason: None,
                path: Some(p.display().to_string()),
            },
            None => EngineInfo {
                id: EngineId::LibheifHelper,
                name: "libheif helper (heif-dec, libde265)".into(),
                version: String::new(),
                kind: EngineKind::HelperProcess,
                license: LIBHEIF_LICENSE.into(),
                available: false,
                unavailable_reason: Some(format!(
                    "looked for {}; the bundled libvips reads HEIC headers but has no HEVC \
                     decoder, so there is no fallback",
                    path.display()
                )),
                path: None,
            },
        }
    }

    fn inspect(&self, path: &Path, limits: &ResourceLimits) -> DoResult<ImageInfo> {
        require_magic(path, Format::Heif)?;
        if self.ctx.helper(helpers::HEIF_DEC).is_none() {
            return Err(self.missing_decoder_error());
        }
        let never = || false;
        let f = self.read_info(path, &never)?;
        let it = f.primary()?;
        limits::check_still(
            it.width as u64,
            it.height as u64,
            it.decoded_channels() as u64,
            if it.bit_depth > 8 { 2 } else { 1 },
            limits,
        )?;
        for (name, bytes) in &it.metadata {
            limits::check_metadata_bytes(*bytes as u64, limits, name)?;
        }
        self.build_info(path, &f)
    }

    fn decode(
        &self,
        path: &Path,
        frame: FrameSelection,
        limits: &ResourceLimits,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Decoded> {
        require_magic(path, Format::Heif)?;
        check_cancel(cancel)?;
        let exe = match self.ctx.helper(helpers::HEIF_DEC) {
            Some(p) => p,
            None => return Err(self.missing_decoder_error()),
        };
        let f = self.read_info(path, cancel)?;
        let it = f.primary()?;
        let info = self.build_info(path, &f)?;

        if !matches!(it.coding.as_deref(), Some("hvc1") | Some("hev1")) {
            return Err(DoError::new(
                ErrorCode::UnsupportedVariant,
                format!(
                    "the primary item of this HEIF is coded as {}, which this adapter does \
                     not decode",
                    it.coding_name()
                ),
            )
            .with_suggestion(if matches!(it.coding.as_deref(), Some("av01")) {
                "AV1-in-HEIF is AVIF; use the AVIF decoder for this file"
            } else {
                "Only HEVC (hvc1/hev1) items are decodable in this build"
            }));
        }

        // Still images only: there is exactly one decodable frame here, so any selection
        // other than "index 0" is an explicit error rather than a silent substitution.
        let (start, _end) = frame.resolve(1)?;
        debug_assert_eq!(start, 0);

        limits::check_still(
            it.width as u64,
            it.height as u64,
            it.decoded_channels() as u64,
            if it.bit_depth > 8 { 2 } else { 1 },
            limits,
        )?;

        let dir = self.ctx.temp_dir()?;
        let requested = dir.path().join("out.png");
        HelperSpec::new(&exe, cancel)
            .args(["--with-exif", "--with-xmp", "--skip-exif-offset", "-o"])
            .arg(&requested)
            .arg(path)
            .timeout(self.ctx.helper_timeout)
            .run()?;
        check_cancel(cancel)?;

        // For a file holding several images `heif-dec` ignores the exact output name and
        // writes `<stem>-<ordinal>.png`, one per item in the order it lists them. The
        // primary item's ordinal is its position in that list, so the right file is picked
        // deliberately instead of trusting whichever one happens to be first on disk.
        let ordinal = f
            .items
            .iter()
            .position(|i| i.id == it.id)
            .map(|p| p + 1)
            .unwrap_or(1);
        let numbered = dir.path().join(format!("out-{ordinal}.png"));
        let out_png = if requested.is_file() {
            requested
        } else if numbered.is_file() {
            numbered
        } else {
            return Err(DoError::new(
                ErrorCode::HelperFailed,
                "heif-dec reported success but wrote no image for the primary item",
            )
            .with_detail(format!(
                "expected {} or {}",
                dir.path().join("out.png").display(),
                dir.path().join(format!("out-{ordinal}.png")).display()
            )));
        };

        let bytes = std::fs::read(&out_png).map_err(|e| {
            DoError::new(
                ErrorCode::HelperFailed,
                "heif-dec reported success but wrote no image",
            )
            .with_detail(e.to_string())
        })?;
        let (header, frames) = png_io::decode_frames(&bytes, limits, cancel)?;
        let pf = frames.first().ok_or_else(|| {
            DoError::new(ErrorCode::MalformedInput, "heif-dec produced an empty PNG")
        })?;
        let mut r: Raster = png_io::frame_to_raster(&header, pf)?;
        r.source_precision = pixels::precision_for_bits(it.bit_depth);
        r.color.cicp = it.cicp;

        let mut metadata = png_io::header_metadata(&header);
        // Sidecars: heif-dec names them after the output file.
        if let Some(b) = read_sidecar(&out_png, "exif") {
            metadata.exif = Some(b);
        }
        if let Some(b) = read_sidecar(&out_png, "xmp") {
            metadata.xmp = Some(b);
        }
        if let Some(icc) = &metadata.icc {
            limits::check_metadata_bytes(icc.len() as u64, limits, "HEIF ICC profile")?;
            r.color.icc = Some(icc.clone());
        }

        let mut notes = vec![format!(
            "decoded the primary item (id {}) of this HEIF; coding {}, {}-bit {}",
            it.id,
            it.coding_name(),
            it.bit_depth,
            it.colorspace
        )];
        if f.items.len() > 1 {
            notes.push(format!(
                "the file holds {} images in total; the {} non-primary item(s) were not \
                 decoded",
                f.items.len(),
                f.items.len() - 1
            ));
        }
        if it.depth {
            notes.push("a depth auxiliary image is present and was not decoded".to_string());
        }
        if it.bit_depth > 8 {
            notes.push(format!(
                "{}-bit samples were read through a 16-bit PNG; values are scaled to the \
                 full 16-bit range and the nominal precision is reported as {:?}",
                it.bit_depth,
                pixels::precision_for_bits(it.bit_depth)
            ));
        }
        for t in &it.transformations {
            notes.push(format!(
                "transformation property reported, not applied: {t}"
            ));
        }

        Ok(Decoded {
            sequence: pixels::single(r),
            info,
            metadata,
            decoded_by: EngineId::LibheifHelper,
            source_jpeg: None,
            notes,
        })
    }
}

impl HeifDecoder {
    fn missing_decoder_error(&self) -> DoError {
        DoError::new(
            ErrorCode::UnsupportedByEngine,
            "the 'heif-dec' helper is not present in this installation, and the bundled \
             libvips has no HEVC decoder",
        )
        .with_detail(format!(
            "looked for {}",
            self.ctx.helper_path(helpers::HEIF_DEC).display()
        ))
        .with_suggestion("See docs/dev/native-deps.md for how libheif is built and bundled")
    }
}

/// Read `<stem>.<ext>` written next to `png` by `heif-dec`, when it exists and is not empty.
fn read_sidecar(png: &Path, ext: &str) -> Option<Vec<u8>> {
    let p = png.with_extension(ext);
    let b = std::fs::read(p).ok()?;
    if b.is_empty() {
        None
    } else {
        Some(b)
    }
}

/// True when the file's coding, as reported by [`parse_heif_info`], is HEVC.
pub fn is_hevc(f: &HeifFileInfo) -> bool {
    f.primary()
        .map(|i| matches!(i.coding.as_deref(), Some("hvc1") | Some("hev1")))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_types::capability::{ResourceLimits, SamplePrecision};
    use std::path::PathBuf;

    fn fixtures() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/generated")
            .canonicalize()
            .expect("fixtures directory")
    }

    fn ctx() -> CodecContext {
        CodecContext::discover_or_empty()
    }

    fn have_tools() -> bool {
        let c = ctx();
        c.helper(helpers::HEIF_ENC).is_some()
            && c.helper(helpers::HEIF_DEC).is_some()
            && c.helper("heif-info").is_some()
    }

    /// There is no HEIC fixture in the corpus, so one is produced here with `heif-enc`.
    fn make_heic(dir: &Path, name: &str, extra: &[&str], sources: &[&str]) -> PathBuf {
        let c = ctx();
        let exe = c.helper(helpers::HEIF_ENC).expect("heif-enc");
        let out = dir.join(name);
        let never = || false;
        let mut spec = HelperSpec::new(exe, &never).args(extra).arg("-o").arg(&out);
        for s in sources {
            spec = spec.arg(fixtures().join(s));
        }
        spec.run().expect("heif-enc produced a HEIC");
        out
    }

    const SAMPLE: &str = "\
MIME type: image/heic
main brand: heic
compatible brands: mif1, heic, miaf

image: 512x512 (id=1), primary
  colorspace: YCbCr, 4:2:0
  bit depth: 10
  color profile: nclx
    colour primaries: 9 (BT.2020)
    transfer characteristics: 16 (PQ)
    matrix coefficients: 9 (BT.2020)
    full range flag: 1 (full)
  alpha channel: yes
  depth channel: yes
metadata:
  Exif: 30 bytes
transformations:
  crop: left=0 top=0 right=31 bottom=47
region annotations:
  none
text items:
  none
properties:
none

image: 256x256 (id=2)
  colorspace: monochrome
  bit depth: 8
  color profile: no
  alpha channel: no
  depth channel: no
metadata:
  none
transformations:
  none
";

    #[test]
    fn parses_a_two_item_report_including_cicp_alpha_and_depth() {
        let f = parse_heif_info(SAMPLE).unwrap();
        assert_eq!(f.mime, "image/heic");
        assert_eq!(f.main_brand, "heic");
        assert_eq!(f.items.len(), 2);
        let p = f.primary().unwrap();
        assert_eq!(p.id, 1);
        assert_eq!((p.width, p.height), (512, 512));
        assert_eq!(p.bit_depth, 10);
        assert_eq!(p.colorspace, "YCbCr");
        assert_eq!(p.chroma.as_deref(), Some("4:2:0"));
        assert!(p.alpha && p.depth);
        let c = p.cicp.unwrap();
        assert_eq!((c.primaries, c.transfer, c.matrix), (9, 16, 9));
        assert!(c.full_range);
        assert_eq!(p.metadata, vec![("Exif".to_string(), 30)]);
        assert_eq!(p.transformations.len(), 1);
        assert_eq!(p.decoded_channels(), 4);
        assert_eq!(f.items[1].colorspace, "monochrome");
        assert_eq!(f.items[1].decoded_channels(), 1);
        assert_eq!(f.items[1].cicp, None);
    }

    #[test]
    fn box_dump_yields_item_codings_and_the_primary_id() {
        let dump = "\
| Box: iinf ----- (Item Information)
| | Box: infe ----- (Item Info Entry)
| | item_ID: 1
| | item_type: hvc1
| | Box: infe ----- (Item Info Entry)
| | item_ID: 2
| | item_type: av01
| Box: pitm ----- (Primary Item)
| item_ID: 2
";
        let (items, primary) = parse_box_dump(dump);
        assert_eq!(
            items,
            vec![(1, "hvc1".to_string()), (2, "av01".to_string())]
        );
        assert_eq!(primary, Some(2));
    }

    #[test]
    fn probe_says_unavailable_with_the_searched_path() {
        let d = HeifDecoder::new(CodecContext::new("Z:/no/such/dir"));
        let p = d.probe();
        assert_eq!(p.id, EngineId::LibheifHelper);
        assert!(!p.available);
        let why = p.unavailable_reason.unwrap();
        assert!(why.contains("heif-dec"), "{why}");
        assert!(why.contains("no HEVC decoder"), "{why}");
    }

    #[test]
    fn a_missing_helper_makes_decode_unsupported_by_engine() {
        let d = HeifDecoder::new(CodecContext::new("Z:/no/such/dir"));
        if !have_tools() {
            return;
        }
        let c = ctx();
        let dir = c.temp_dir().unwrap();
        let f = make_heic(dir.path(), "x.heic", &["-q", "70"], &["noise_rgb_512.png"]);
        let e = d
            .decode(&f, FrameSelection::All, &ResourceLimits::default(), &|| {
                false
            })
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedByEngine);
        assert!(e.detail.unwrap().contains("heif-dec"));
    }

    #[test]
    fn round_trip_reports_real_coding_depth_and_chroma() {
        if !have_tools() {
            eprintln!("skipped: libheif helpers not present");
            return;
        }
        let c = ctx();
        let dir = c.temp_dir().unwrap();
        let f = make_heic(
            dir.path(),
            "t444.heic",
            &["-q", "80", "-p", "chroma=444"],
            &["noise_rgb_512.png"],
        );
        let d = HeifDecoder::discover();
        let i = d.inspect(&f, &ResourceLimits::default()).unwrap();
        assert_eq!(i.format, Format::Heif);
        assert_eq!(i.inspected_by, EngineId::LibheifHelper);
        assert!(i.variant.contains("HEVC"), "{}", i.variant);
        assert_eq!(i.precision, SamplePrecision::Int8);
        assert_eq!(i.chroma, Some(ChromaSubsampling::Yuv444));
        assert_eq!(i.width, 512);
        assert_eq!(i.file_digest.len(), 64);

        let out = d
            .decode(&f, FrameSelection::All, &ResourceLimits::default(), &|| {
                false
            })
            .unwrap();
        assert_eq!(out.decoded_by, EngineId::LibheifHelper);
        let r = out.first().unwrap();
        assert_eq!((r.width, r.height, r.channels), (512, 512, 3));
        assert_eq!(r.source_precision, SamplePrecision::Int8);
        assert!(out.notes.iter().any(|n| n.contains("primary item")));
    }

    #[test]
    fn ten_bit_heic_keeps_sixteen_bit_samples() {
        if !have_tools() {
            eprintln!("skipped: libheif helpers not present");
            return;
        }
        let c = ctx();
        let dir = c.temp_dir().unwrap();
        let f = make_heic(
            dir.path(),
            "t10.heic",
            &["-q", "90", "-b", "10", "-p", "chroma=444"],
            &["gradient_rgb16_1024x64.png"],
        );
        let d = HeifDecoder::discover();
        let i = d.inspect(&f, &ResourceLimits::default()).unwrap();
        assert_eq!(i.precision, SamplePrecision::Int10, "{}", i.variant);
        let out = d
            .decode(&f, FrameSelection::All, &ResourceLimits::default(), &|| {
                false
            })
            .unwrap();
        let r = out.first().unwrap();
        assert_eq!(r.source_precision, SamplePrecision::Int10);
        match &r.samples {
            do_raster::Samples::U16(v) => assert!(v.iter().any(|&s| s > 255)),
            other => panic!("expected 16-bit samples, got {:?}", other.format()),
        }
    }

    #[test]
    fn alpha_grayscale_and_burst_files_are_described_honestly() {
        if !have_tools() {
            eprintln!("skipped: libheif helpers not present");
            return;
        }
        let c = ctx();
        let dir = c.temp_dir().unwrap();
        let d = HeifDecoder::discover();

        let a = make_heic(
            dir.path(),
            "alpha.heic",
            &["-q", "70"],
            &["rgba_alpha_gradient_256.png"],
        );
        let i = d.inspect(&a, &ResourceLimits::default()).unwrap();
        assert_eq!(i.alpha, AlphaMode::Straight);
        assert_eq!(i.channels, 4);

        let g = make_heic(
            dir.path(),
            "gray.heic",
            &["-q", "70"],
            &["gradient_gray8_256x32.png"],
        );
        let i = d.inspect(&g, &ResourceLimits::default()).unwrap();
        assert_eq!(i.pixel_model, PixelModel::Gray);
        assert_eq!(i.chroma, Some(ChromaSubsampling::Mono));

        let burst = make_heic(
            dir.path(),
            "burst.heic",
            &["-q", "70"],
            &["noise_rgb_512.png", "odd_33x17_rgb.png"],
        );
        let i = d.inspect(&burst, &ResourceLimits::default()).unwrap();
        assert!(
            i.warnings.iter().any(|w| w.contains("holds 2 images")),
            "{:?}",
            i.warnings
        );
        let out = d
            .decode(
                &burst,
                FrameSelection::All,
                &ResourceLimits::default(),
                &|| false,
            )
            .unwrap();
        assert_eq!(out.sequence.frames.len(), 1);
        assert!(
            out.notes.iter().any(|n| n.contains("non-primary")),
            "{:?}",
            out.notes
        );
    }

    #[test]
    fn an_avif_reaching_this_adapter_is_refused_by_coding() {
        if !have_tools() {
            eprintln!("skipped: libheif helpers not present");
            return;
        }
        // The AVIF fixture sniffs as Format::Avif, so `require_magic` rejects it first;
        // that is the honest answer and it names the real format.
        let d = HeifDecoder::discover();
        let f = fixtures().join("avif_alpha.avif");
        let e = d.inspect(&f, &ResourceLimits::default()).unwrap_err();
        assert_eq!(e.code, ErrorCode::UnrecognizedInput);
        assert!(e.message.contains("AVIF"), "{}", e.message);
    }

    #[test]
    fn exif_survives_the_round_trip_without_the_heif_offset_header() {
        if !have_tools() {
            eprintln!("skipped: libheif helpers not present");
            return;
        }
        // heif-enc reads Exif out of the PNG `eXIf` chunk, so a PNG is built here with one.
        let c = ctx();
        let dir = c.temp_dir().unwrap();
        let src = crate::pixels::raster_u8(
            8,
            8,
            3,
            (0..192u32).map(|i| (i % 251) as u8).collect(),
            do_raster::ColorInfo::default(),
        )
        .unwrap();
        let exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x01\0\0\0\0\0\0\0".to_vec();
        let png = png_io::write(
            &src,
            &png_io::PngWriteOptions {
                exif: Some(exif.clone()),
                ..Default::default()
            },
        )
        .unwrap();
        let png_path = dir.path().join("meta.png");
        std::fs::write(&png_path, png).unwrap();

        let exe = c.helper(helpers::HEIF_ENC).unwrap();
        let heic = dir.path().join("meta.heic");
        let never = || false;
        HelperSpec::new(exe, &never)
            .args(["-q", "80", "-o"])
            .arg(&heic)
            .arg(&png_path)
            .run()
            .unwrap();

        let out = HeifDecoder::discover()
            .decode(
                &heic,
                FrameSelection::All,
                &ResourceLimits::default(),
                &|| false,
            )
            .unwrap();
        let back = out.metadata.exif.expect("Exif came back");
        assert!(
            back.starts_with(b"II*\0"),
            "{:?}",
            &back[..4.min(back.len())]
        );
        assert_eq!(back, exif);
    }

    #[test]
    fn limits_fire_before_allocation_and_malformed_input_never_panics() {
        if !have_tools() {
            eprintln!("skipped: libheif helpers not present");
            return;
        }
        let c = ctx();
        let dir = c.temp_dir().unwrap();
        let f = make_heic(
            dir.path(),
            "lim.heic",
            &["-q", "70"],
            &["noise_rgb_512.png"],
        );
        let d = HeifDecoder::discover();
        let tight = ResourceLimits {
            max_dimension: 64,
            ..Default::default()
        };
        assert_eq!(
            d.inspect(&f, &tight).unwrap_err().code,
            ErrorCode::LimitExceeded
        );
        assert_eq!(
            d.decode(&f, FrameSelection::All, &tight, &|| false)
                .unwrap_err()
                .code,
            ErrorCode::LimitExceeded
        );

        // A HEIC keeps its metadata boxes at the front, so `heif-info` can still describe a
        // truncated file; the contract here is that *decoding* it fails with a structured
        // error and never panics.
        let good = std::fs::read(&f).unwrap();
        let cut = dir.path().join("cut.heic");
        std::fs::write(&cut, &good[..good.len() / 4]).unwrap();
        let e = d
            .decode(
                &cut,
                FrameSelection::All,
                &ResourceLimits::default(),
                &|| false,
            )
            .unwrap_err();
        assert!(
            matches!(
                e.code,
                ErrorCode::HelperFailed
                    | ErrorCode::MalformedInput
                    | ErrorCode::WorkerCrashed
                    | ErrorCode::UnrecognizedInput
            ),
            "{e:?}"
        );

        // Bytes with a valid HEIF signature but nothing behind it.
        let garbage = dir.path().join("garbage.heic");
        let mut g = good[..24].to_vec();
        g.extend_from_slice(&[0x5A; 512]);
        std::fs::write(&garbage, &g).unwrap();
        let r = d.inspect(&garbage, &ResourceLimits::default());
        if let Err(e) = r {
            assert!(
                matches!(
                    e.code,
                    ErrorCode::HelperFailed
                        | ErrorCode::MalformedInput
                        | ErrorCode::WorkerCrashed
                        | ErrorCode::UnrecognizedInput
                ),
                "{e:?}"
            );
        }
    }

    #[test]
    fn cancellation_is_honoured() {
        if !have_tools() {
            eprintln!("skipped: libheif helpers not present");
            return;
        }
        let c = ctx();
        let dir = c.temp_dir().unwrap();
        let f = make_heic(dir.path(), "c.heic", &["-q", "70"], &["odd_33x17_rgb.png"]);
        let e = HeifDecoder::discover()
            .decode(&f, FrameSelection::All, &ResourceLimits::default(), &|| {
                true
            })
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
    }
}
