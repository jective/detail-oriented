//! SVG rasterisation on import ([`Format::Svg`]) with usvg + resvg + tiny-skia.
//!
//! **SVG is import-only. It is never an export destination**, so this module has no
//! encoder and the capability registry must report SVG encode as absent.
//!
//! # Rasterisation size and DPI policy
//!
//! An SVG has no pixels of its own, so the size is a *decision* and this module states it
//! rather than inventing one:
//!
//! * By default the raster is the SVG's own `width`/`height` (or its `viewBox` when those
//!   are relative), resolved by usvg at [`SvgDecoder::DEFAULT_DPI`] = 96 dpi — the CSS
//!   reference pixel, which is what every browser uses. Fractional sizes are rounded up so
//!   nothing is cropped.
//! * [`SvgDecoder::with_dpi`] changes the unit resolution (a `10mm` wide drawing at 300 dpi
//!   becomes 118 px instead of 38 px).
//! * [`SvgDecoder::with_size`] overrides the pixel size outright; the drawing is scaled to
//!   fit it, keeping the SVG's own aspect ratio decision out of the way by scaling each
//!   axis independently.
//!
//! Whatever is chosen is written into [`Decoded::notes`] and into [`ImageInfo::variant`],
//! so a caller never has to guess where the number came from.
//!
//! # Font policy
//!
//! System fonts are **off** by default: the [`fontdb`] database starts empty, which makes
//! rasterisation reproducible on every machine and inside CI. usvg then cannot resolve any
//! `font-family`, so text elements are dropped from the rendered tree. That materially
//! changes the picture, so whenever the document contains a `<text>`/`<tspan>` element a
//! note says exactly what happened. [`SvgDecoder::with_system_fonts`] opts in to the
//! machine's installed fonts, and the note then records how many faces were loaded.
//!
//! # Security contract (tested)
//!
//! * **No network access and no external file reads.** [`usvg::Options::resources_dir`] is
//!   `None` and the `image_href_resolver`'s string resolver refuses every href, so only
//!   embedded `data:` URIs can become an image. usvg itself never performs a network
//!   request; this closes the local-file path that it *does* support by default. Every
//!   refusal is counted and reported in the notes.
//! * **Bounded expansion.** The internal DTD subset is scanned before parsing:
//!   entity-reference depth is checked against
//!   [`ResourceLimits::max_svg_recursion`], reference cycles are rejected, and a
//!   conservative upper bound on the expanded document size is checked against
//!   [`ResourceLimits::max_decompressed_bytes`]. usvg additionally caps a document at one
//!   million elements and rejects recursive `<use>` chains itself.
//! * **Bounded output.** The pixel dimensions and total sample count are checked against
//!   the limits *before* the tiny-skia pixmap is allocated.
//!
//! # Alpha
//!
//! resvg composites into a premultiplied RGBA8 pixmap. The samples are handed back exactly
//! as produced, with [`AlphaMode::Premultiplied`] declared, rather than being
//! un-premultiplied here — that round trip through 8-bit integers would lose information
//! for no reason. Callers that need straight alpha use [`crate::pixels::unpremultiply`].

use crate::api::{check_cancel, Decoded, Decoder, FrameSelection, MetadataBlobs};
use crate::context::CodecContext;
use crate::decode_simple::{base_image_info, read_file};
use crate::limits;
use crate::pixels;
use do_raster::{ColorInfo, Raster, Samples};
use do_types::capability::{EngineInfo, EngineKind, PixelModel, ResourceLimits, SamplePrecision};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::inspect::{AlphaMode, ImageInfo};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

/// Version of the resvg/usvg pair this build links (pinned in the workspace manifest).
pub const RESVG_VERSION: &str = "0.48.1";

// ---------------------------------------------------------------------------------------
// entity-expansion budget
// ---------------------------------------------------------------------------------------

/// What the pre-parse scan of the internal DTD subset found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityBudget {
    /// Number of `<!ENTITY …>` declarations.
    pub declarations: usize,
    /// Deepest chain of entity references (a literal entity has depth 1).
    pub max_depth: u32,
    /// Conservative upper bound, in bytes, on the document after every reference is
    /// expanded. It over-counts references that appear inside entity values, which is the
    /// safe direction for a limit.
    pub expanded_bytes_bound: u64,
}

/// True when the root `<svg>` element carries enough to determine an intrinsic size:
/// a `viewBox`, or both a `width` and a `height`.
///
/// A heuristic scan of the root element's attribute text, used only to decide whether a
/// note must warn that usvg fell back to its 100x100 default size. It never changes what
/// is rendered.
pub fn root_declares_size(text: &str) -> bool {
    let Some(start) = text.find("<svg") else {
        return false;
    };
    let rest = &text[start..];
    let end = rest.find('>').map(|e| e + 1).unwrap_or(rest.len());
    let tag = &rest[..end];
    tag.contains("viewBox") || (tag.contains("width") && tag.contains("height"))
}

/// Extract `name -> value` for every `<!ENTITY name "value">` in the text.
fn collect_entities(text: &str) -> Vec<(String, String)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0usize;
    while let Some(found) = text[at..].find("<!ENTITY") {
        let mut i = at + found + "<!ENTITY".len();
        // name
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        // Parameter entities (`<!ENTITY % name …>`) are not expanded in content; skip them.
        if i < bytes.len() && bytes[i] == b'%' {
            at = i;
            continue;
        }
        let name_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let name = text[name_start..i].to_string();
        // quoted value
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || (bytes[i] != b'"' && bytes[i] != b'\'') {
            at = i.max(at + 1);
            continue;
        }
        let quote = bytes[i];
        i += 1;
        let value_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        out.push((name, text[value_start..i].to_string()));
        at = i + 1;
    }
    out
}

/// Count `&name;` references in `s`.
fn count_references(s: &str, names: &[String]) -> Vec<(usize, usize)> {
    names
        .iter()
        .enumerate()
        .map(|(i, n)| (i, s.matches(&format!("&{n};")).count()))
        .filter(|(_, c)| *c > 0)
        .collect()
}

fn resolve_entity(
    idx: usize,
    values: &[String],
    names: &[String],
    memo: &mut HashMap<usize, (u32, u64)>,
    stack: &mut Vec<usize>,
) -> DoResult<(u32, u64)> {
    if let Some(v) = memo.get(&idx) {
        return Ok(*v);
    }
    if stack.contains(&idx) {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            format!(
                "the XML entity '{}' refers to itself, directly or through a cycle",
                names[idx]
            ),
        )
        .with_suggestion("Remove the recursive entity definition from the document's DOCTYPE"));
    }
    stack.push(idx);
    let body = &values[idx];
    let mut size = body.len() as u64;
    let mut depth = 1u32;
    for (child, count) in count_references(body, names) {
        let (d, s) = resolve_entity(child, values, names, memo, stack)?;
        depth = depth.max(d.saturating_add(1));
        let ref_len = (names[child].len() + 2) as u64;
        size = size
            .saturating_add(s.saturating_mul(count as u64))
            .saturating_sub(ref_len.saturating_mul(count as u64));
    }
    stack.pop();
    memo.insert(idx, (depth, size));
    Ok((depth, size))
}

/// Scan the document's entity declarations and check them against the limits **before**
/// handing the text to the XML parser.
pub fn check_entity_expansion(text: &str, limits: &ResourceLimits) -> DoResult<EntityBudget> {
    let decls = collect_entities(text);
    if decls.is_empty() {
        return Ok(EntityBudget {
            declarations: 0,
            max_depth: 0,
            expanded_bytes_bound: text.len() as u64,
        });
    }
    let names: Vec<String> = decls.iter().map(|(n, _)| n.clone()).collect();
    let values: Vec<String> = decls.iter().map(|(_, v)| v.clone()).collect();
    let mut memo = HashMap::new();
    let mut max_depth = 0u32;
    for i in 0..names.len() {
        let (d, _) = resolve_entity(i, &values, &names, &mut memo, &mut Vec::new())?;
        max_depth = max_depth.max(d);
    }
    let mut total = text.len() as u64;
    for (i, count) in count_references(text, &names) {
        let (_, s) = memo[&i];
        total = total.saturating_add(s.saturating_mul(count as u64));
    }
    if max_depth > limits.max_svg_recursion {
        return Err(DoError::new(
            ErrorCode::LimitExceeded,
            format!(
                "the SVG's entity references nest {max_depth} deep, above the {} level limit",
                limits.max_svg_recursion
            ),
        )
        .with_suggestion("Raise the SVG recursion limit in Settings › Limits if this is genuine"));
    }
    if total > limits.max_decompressed_bytes {
        return Err(DoError::new(
            ErrorCode::LimitExceeded,
            format!(
                "expanding the SVG's entities would produce at least {total} bytes, above the {} \
                 byte limit",
                limits.max_decompressed_bytes
            ),
        )
        .with_suggestion("This is the shape of an entity-expansion ('billion laughs') bomb"));
    }
    Ok(EntityBudget {
        declarations: decls.len(),
        max_depth,
        expanded_bytes_bound: total,
    })
}

// ---------------------------------------------------------------------------------------
// the decoder
// ---------------------------------------------------------------------------------------

/// Rasterising decoder for SVG documents ([`Format::Svg`]), engine [`EngineId::Resvg`].
///
/// See the module documentation for the size/DPI, font and security policies; every one of
/// them is reported in [`Decoded::notes`].
#[derive(Debug, Clone)]
pub struct SvgDecoder {
    _ctx: CodecContext,
    dpi: f32,
    target: Option<(u32, u32)>,
    system_fonts: bool,
}

/// What one parse produced, before rasterisation.
struct Parsed {
    tree: usvg::Tree,
    width: u32,
    height: u32,
    natural_w: f32,
    natural_h: f32,
    notes: Vec<String>,
    refused_hrefs: u32,
}

impl SvgDecoder {
    /// The CSS reference resolution used when the caller does not choose one.
    pub const DEFAULT_DPI: f32 = 96.0;

    /// Build a decoder bound to an adapter context, with the default policy: 96 dpi, the
    /// SVG's own size, and no system fonts.
    pub fn new(ctx: &CodecContext) -> Self {
        Self {
            _ctx: ctx.clone(),
            dpi: Self::DEFAULT_DPI,
            target: None,
            system_fonts: false,
        }
    }

    /// Resolve the document's physical units at `dpi` instead of 96.
    pub fn with_dpi(mut self, dpi: f32) -> Self {
        self.dpi = dpi;
        self
    }

    /// Rasterise at an explicit pixel size instead of the document's own.
    pub fn with_size(mut self, width: u32, height: u32) -> Self {
        self.target = Some((width, height));
        self
    }

    /// Load the machine's installed fonts so `<text>` elements can be rendered.
    ///
    /// Off by default, because it makes the output depend on what is installed.
    pub fn with_system_fonts(mut self, on: bool) -> Self {
        self.system_fonts = on;
        self
    }

    /// The rasterisation size this decoder is configured to produce, as a sentence.
    pub fn size_policy(&self) -> String {
        match self.target {
            Some((w, h)) => format!("caller-specified {w}x{h} px"),
            None => format!("the SVG's own width/height resolved at {} dpi", self.dpi),
        }
    }

    fn parse(&self, bytes: &[u8], limits: &ResourceLimits) -> DoResult<Parsed> {
        let text = std::str::from_utf8(bytes).map_err(|_| {
            DoError::new(
                ErrorCode::MalformedInput,
                "the SVG is not valid UTF-8 (gzip-compressed SVGZ is not decoded by this build)",
            )
            .with_suggestion("Decompress an .svgz file before importing it")
        })?;
        let budget = check_entity_expansion(text, limits)?;

        let refused = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&refused);
        let mut opts = usvg::Options {
            // No directory is ever consulted for a relative href.
            resources_dir: None,
            dpi: self.dpi,
            image_href_resolver: usvg::ImageHrefResolver {
                // Embedded `data:` URIs are still decoded — they carry no external access.
                resolve_data: usvg::ImageHrefResolver::default_data_resolver(),
                // Everything else (http(s):, file:, relative paths) is refused outright.
                resolve_string: Box::new(move |_href, _opts| {
                    counter.fetch_add(1, Ordering::Relaxed);
                    None
                }),
            },
            ..usvg::Options::default()
        };
        let mut notes = Vec::new();
        let mut font_faces = 0usize;
        if self.system_fonts {
            let db = opts.fontdb_mut();
            db.load_system_fonts();
            font_faces = db.len();
        }

        let tree = usvg::Tree::from_data(bytes, &opts).map_err(|e| match e {
            usvg::Error::ElementsLimitReached => DoError::new(
                ErrorCode::LimitExceeded,
                "the SVG exceeds usvg's one-million-element limit",
            )
            .with_suggestion("This is the shape of an element-expansion bomb"),
            usvg::Error::InvalidSize => DoError::new(
                ErrorCode::MalformedInput,
                "the SVG declares no usable size: width/height are not positive and there is no \
                 viewBox",
            )
            .with_suggestion("Add a viewBox, or rasterise at an explicit size"),
            usvg::Error::ParsingFailed(ref pe) if format!("{pe}").contains("entity") => {
                DoError::new(
                    ErrorCode::LimitExceeded,
                    format!("the XML parser refused this document's entity expansion: {pe}"),
                )
                .with_suggestion(
                    "This is the shape of an entity-expansion ('billion laughs') bomb; the \
                     document was rejected before any of it was expanded",
                )
            }
            other => DoError::new(
                ErrorCode::MalformedInput,
                format!("the SVG could not be parsed: {other}"),
            ),
        })?;

        let size = tree.size();
        let (nw, nh) = (size.width(), size.height());
        let (w, h) = match self.target {
            Some((w, h)) => {
                notes.push(format!(
                    "rasterised at the caller's {w}x{h} px; the document's own size at {} dpi is \
                     {nw:.2}x{nh:.2} px",
                    self.dpi
                ));
                (w, h)
            }
            None => {
                let w = nw.ceil().max(1.0) as u32;
                let h = nh.ceil().max(1.0) as u32;
                if root_declares_size(text) {
                    notes.push(format!(
                        "rasterised at {w}x{h} px: the SVG's own width/height resolved at {} dpi \
                         ({nw:.2}x{nh:.2} px, rounded up)",
                        self.dpi
                    ));
                } else {
                    notes.push(format!(
                        "the root <svg> declares neither a viewBox nor both width and height, so \
                         there is no intrinsic size: usvg's {w}x{h} px fallback was used. Pass an \
                         explicit size with SvgDecoder::with_size if that is not what you want"
                    ));
                }
                (w, h)
            }
        };

        let has_text = text.contains("<text") || text.contains("<tspan");
        if has_text {
            if self.system_fonts {
                notes.push(format!(
                    "the document contains text; {font_faces} system font face(s) were loaded, so \
                     the rendering depends on this machine's installed fonts"
                ));
            } else {
                notes.push(
                    "the document contains text but system fonts are disabled (the default, for \
                     reproducible output): usvg could resolve no font family, so text elements \
                     are NOT rendered. Enable system fonts with SvgDecoder::with_system_fonts."
                        .to_string(),
                );
            }
        }
        if budget.declarations > 0 {
            notes.push(format!(
                "{} XML entity declaration(s), nesting {} deep, expanding to at most {} bytes — \
                 within the {} level / {} byte limits",
                budget.declarations,
                budget.max_depth,
                budget.expanded_bytes_bound,
                limits.max_svg_recursion,
                limits.max_decompressed_bytes
            ));
        }

        Ok(Parsed {
            tree,
            width: w,
            height: h,
            natural_w: nw,
            natural_h: nh,
            notes,
            refused_hrefs: refused.load(Ordering::Relaxed),
        })
    }
}

impl Decoder for SvgDecoder {
    fn probe(&self) -> EngineInfo {
        EngineInfo {
            id: EngineId::Resvg,
            name: format!(
                "resvg + usvg + tiny-skia (import only; {}; system fonts {})",
                self.size_policy(),
                if self.system_fonts { "on" } else { "off" }
            ),
            version: RESVG_VERSION.to_string(),
            kind: EngineKind::InProcess,
            license: "MPL-2.0".to_string(),
            available: true,
            unavailable_reason: None,
            path: None,
        }
    }

    fn inspect(&self, path: &Path, limits: &ResourceLimits) -> DoResult<ImageInfo> {
        let bytes = read_file(path)?;
        let p = self.parse(&bytes, limits)?;
        limits::check_still(u64::from(p.width), u64::from(p.height), 4, 1, limits)?;

        let mut info = base_image_info(
            Format::Svg,
            EngineId::Resvg,
            p.width,
            p.height,
            PixelModel::Rgba,
            4,
            SamplePrecision::Int8,
            AlphaMode::Premultiplied,
            bytes.len() as u64,
            crate::digest_hex(&bytes),
        );
        info.variant = format!(
            "SVG rasterised by resvg {RESVG_VERSION} to {}x{} px ({}); intrinsic size \
             {:.2}x{:.2} px at {} dpi",
            p.width,
            p.height,
            self.size_policy(),
            p.natural_w,
            p.natural_h,
            self.dpi
        );
        info.warnings.push(
            "SVG is vector: the imported image is a rasterisation at the size above, and SVG is \
             never an export destination"
                .to_string(),
        );
        if p.refused_hrefs > 0 {
            info.warnings.push(format!(
                "{} external reference(s) were refused: this decoder reads no file and makes no \
                 network request; only embedded data: URIs are honoured",
                p.refused_hrefs
            ));
        }
        for n in &p.notes {
            info.warnings.push(n.clone());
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
        check_cancel(cancel)?;
        frame.resolve(1)?;
        let bytes = read_file(path)?;
        let info = self.inspect(path, limits)?;
        let p = self.parse(&bytes, limits)?;

        // Every limit is checked before the pixmap below exists.
        limits::check_still(u64::from(p.width), u64::from(p.height), 4, 1, limits)?;
        check_cancel(cancel)?;

        let mut pixmap = tiny_skia::Pixmap::new(p.width, p.height).ok_or_else(|| {
            DoError::new(
                ErrorCode::LimitExceeded,
                format!(
                    "a {}x{} px pixmap could not be allocated for this SVG",
                    p.width, p.height
                ),
            )
            .with_suggestion("Rasterise at a smaller explicit size")
        })?;
        let sx = p.width as f32 / p.natural_w;
        let sy = p.height as f32 / p.natural_h;
        resvg::render(
            &p.tree,
            tiny_skia::Transform::from_scale(sx, sy),
            &mut pixmap.as_mut(),
        );
        check_cancel(cancel)?;

        let mut notes = p.notes;
        notes.push(
            "resvg composites into a premultiplied RGBA8 buffer; the samples are returned \
             premultiplied and the raster declares it (no lossy round trip is performed here)"
                .to_string(),
        );
        if p.refused_hrefs > 0 {
            notes.push(format!(
                "{} external reference(s) refused: no file was read and no network request was \
                 made; only embedded data: URIs are resolved",
                p.refused_hrefs
            ));
        }
        if (sx - 1.0).abs() > f32::EPSILON || (sy - 1.0).abs() > f32::EPSILON {
            notes.push(format!(
                "the drawing was scaled by {sx:.4}x{sy:.4} to reach the target size"
            ));
        }

        let raster = Raster::new(
            p.width,
            p.height,
            4,
            PixelModel::Rgba,
            AlphaMode::Premultiplied,
            SamplePrecision::Int8,
            Samples::U8(pixmap.take()),
            ColorInfo::default(),
        )?;
        Ok(Decoded {
            sequence: pixels::single(raster),
            info,
            metadata: MetadataBlobs::default(),
            decoded_by: EngineId::Resvg,
            source_jpeg: None,
            notes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::never_cancel;

    fn fixture(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/generated")
            .join(name)
    }

    fn ctx() -> CodecContext {
        CodecContext::discover_or_empty()
    }

    fn limits() -> ResourceLimits {
        ResourceLimits::default()
    }

    fn u8s(r: &Raster) -> &[u8] {
        match &r.samples {
            Samples::U8(v) => v,
            other => panic!("expected U8, got {:?}", other.format()),
        }
    }

    #[test]
    fn simple_vector_rasterises_at_its_declared_size() {
        let d = SvgDecoder::new(&ctx());
        let p = fixture("vector_simple.svg");
        let info = d.inspect(&p, &limits()).unwrap();
        assert_eq!((info.width, info.height), (200, 120));
        assert_eq!(info.channels, 4);
        assert_eq!(info.alpha, AlphaMode::Premultiplied);
        assert!(info.variant.contains("96 dpi"), "{}", info.variant);

        let dec = d
            .decode(&p, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        assert_eq!(dec.decoded_by, EngineId::Resvg);
        let r = dec.first().unwrap();
        assert_eq!((r.width, r.height, r.channels), (200, 120, 4));
        assert_eq!(u8s(r).len(), 200 * 120 * 4);
        // The orange rectangle at (10,10)-(90,70) must actually be painted.
        let at = (30 * 200 + 30) * 4;
        assert!(u8s(r)[at + 3] > 200, "the rectangle was not rendered");
        assert!(
            dec.notes.iter().any(|n| n.contains("96 dpi")),
            "the size decision must be in the notes: {:?}",
            dec.notes
        );
    }

    #[test]
    fn text_without_system_fonts_is_reported_loudly() {
        let dec = SvgDecoder::new(&ctx())
            .decode(
                &fixture("vector_simple.svg"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        let note = dec
            .notes
            .iter()
            .find(|n| n.contains("system fonts are disabled"))
            .expect("the font policy must be stated when the document has text");
        assert!(note.contains("NOT rendered"), "{note}");
    }

    #[test]
    fn system_fonts_can_be_opted_into_and_the_note_changes() {
        let dec = SvgDecoder::new(&ctx())
            .with_system_fonts(true)
            .decode(
                &fixture("vector_simple.svg"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        assert!(
            dec.notes
                .iter()
                .any(|n| n.contains("system font face(s) were loaded")),
            "{:?}",
            dec.notes
        );
    }

    #[test]
    fn dpi_and_explicit_size_override_the_default() {
        let p = fixture("vector_simple.svg");
        // The fixture declares px units, so a DPI change does not resize it — but an
        // explicit size always does, and the note must say where the number came from.
        let d = SvgDecoder::new(&ctx()).with_size(400, 240);
        let dec = d
            .decode(&p, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        let r = dec.first().unwrap();
        assert_eq!((r.width, r.height), (400, 240));
        assert!(dec.notes.iter().any(|n| n.contains("caller's 400x240 px")));
        assert!(dec
            .notes
            .iter()
            .any(|n| n.contains("scaled by 2.0000x2.0000")));

        let hi = SvgDecoder::new(&ctx()).with_dpi(192.0);
        assert!(hi.probe().name.contains("192"));
        assert!(hi.size_policy().contains("192"));
    }

    #[test]
    fn external_references_are_refused_and_counted() {
        let d = SvgDecoder::new(&ctx());
        let p = fixture("malformed_svg_external_refs.svg");
        let info = d.inspect(&p, &limits()).unwrap();
        assert!(
            info.warnings
                .iter()
                .any(|w| w.contains("external reference(s) were refused")),
            "{:?}",
            info.warnings
        );
        let dec = d
            .decode(&p, FrameSelection::All, &limits(), &never_cancel())
            .unwrap();
        let note = dec
            .notes
            .iter()
            .find(|n| n.contains("external reference(s) refused"))
            .expect("the refusal must be recorded");
        // The fixture has an http: and a file: reference; both must be refused.
        assert!(note.starts_with('2'), "{note}");
        assert!(note.contains("no network request"), "{note}");
        // Nothing from win.ini can have reached the canvas: it is empty.
        let r = dec.first().unwrap();
        assert_eq!((r.width, r.height), (64, 64));
        assert!(
            u8s(r).iter().all(|&b| b == 0),
            "a refused reference must leave the canvas untouched"
        );
    }

    #[test]
    fn embedded_data_uris_are_still_honoured() {
        let d = SvgDecoder::new(&ctx());
        let dec = d
            .decode(
                &fixture("vector_with_embedded_raster.svg"),
                FrameSelection::All,
                &limits(),
                &never_cancel(),
            )
            .unwrap();
        let r = dec.first().unwrap();
        assert!(
            u8s(r).iter().any(|&b| b != 0),
            "an embedded data: URI must still be rasterised"
        );
        assert!(
            !dec.notes
                .iter()
                .any(|n| n.contains("external reference(s) refused")),
            "an embedded image is not an external reference: {:?}",
            dec.notes
        );
    }

    #[test]
    fn billion_laughs_stays_within_the_limits() {
        let d = SvgDecoder::new(&ctx());
        let p = fixture("malformed_svg_billion_laughs.svg");
        // The pre-parse scan measures the bomb honestly: five levels, ~600 KB expanded.
        let text = std::fs::read_to_string(&p).unwrap();
        let budget = check_entity_expansion(&text, &limits()).unwrap();
        assert_eq!(budget.max_depth, 5);
        assert!(budget.expanded_bytes_bound > 500_000, "{budget:?}");

        // With the default (generous) limits the pre-scan passes and roxmltree's own
        // expansion guard refuses the document. Either way it is bounded, never expanded.
        let e = d
            .decode(&p, FrameSelection::All, &limits(), &never_cancel())
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::LimitExceeded);
        assert!(e.message.contains("entity"), "{}", e.message);

        // A tighter recursion limit stops it before the parser ever sees it.
        let shallow = ResourceLimits {
            max_svg_recursion: 3,
            ..Default::default()
        };
        let e = d.inspect(&p, &shallow).unwrap_err();
        assert_eq!(e.code, ErrorCode::LimitExceeded);
        assert!(e.message.contains("nest 5 deep"), "{}", e.message);

        // So does a tight expansion budget.
        let small = ResourceLimits {
            max_decompressed_bytes: 4096,
            ..Default::default()
        };
        let e = d.inspect(&p, &small).unwrap_err();
        assert_eq!(e.code, ErrorCode::LimitExceeded);
        assert!(e.suggestion.unwrap().contains("billion laughs"));
    }

    #[test]
    fn recursive_entities_are_rejected_not_expanded() {
        let doc = r#"<?xml version="1.0"?><!DOCTYPE svg [<!ENTITY a "&b;"><!ENTITY b "&a;">]>
            <svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><title>&a;</title></svg>"#;
        let e = check_entity_expansion(doc, &limits()).unwrap_err();
        assert_eq!(e.code, ErrorCode::MalformedInput);
        assert!(e.message.contains("refers to itself"), "{}", e.message);
    }

    #[test]
    fn entity_budget_counts_a_simple_chain() {
        let doc = r#"<!DOCTYPE svg [<!ENTITY a "xxxx"><!ENTITY b "&a;&a;&a;">]><svg>&b;</svg>"#;
        let b = check_entity_expansion(doc, &limits()).unwrap();
        assert_eq!(b.declarations, 2);
        assert_eq!(b.max_depth, 2);
        assert!(b.expanded_bytes_bound > doc.len() as u64);
    }

    #[test]
    fn a_document_without_entities_has_an_empty_budget() {
        let b = check_entity_expansion("<svg/>", &limits()).unwrap();
        assert_eq!(b.declarations, 0);
        assert_eq!(b.max_depth, 0);
    }

    #[test]
    fn output_dimension_limits_are_enforced_before_allocation() {
        let tight = ResourceLimits {
            max_dimension: 32,
            ..Default::default()
        };
        let e = SvgDecoder::new(&ctx())
            .inspect(&fixture("vector_simple.svg"), &tight)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::LimitExceeded);

        let few = ResourceLimits {
            max_samples: 100,
            ..Default::default()
        };
        let e = SvgDecoder::new(&ctx())
            .decode(
                &fixture("vector_simple.svg"),
                FrameSelection::All,
                &few,
                &never_cancel(),
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::LimitExceeded);
    }

    #[test]
    fn malformed_svg_gives_a_structured_error_and_never_panics() {
        let dir = tempfile::tempdir().unwrap();
        let d = SvgDecoder::new(&ctx());

        let p = dir.path().join("broken.svg");
        std::fs::write(&p, b"<svg><unclosed>").unwrap();
        assert_eq!(
            d.inspect(&p, &limits()).unwrap_err().code,
            ErrorCode::MalformedInput
        );

        // A document with no intrinsic size is not an error, but the fallback must be
        // announced rather than silently invented.
        let p = dir.path().join("nosize.svg");
        std::fs::write(&p, br#"<svg xmlns="http://www.w3.org/2000/svg"/>"#).unwrap();
        let info = d.inspect(&p, &limits()).unwrap();
        assert!(
            info.warnings
                .iter()
                .any(|w| w.contains("no intrinsic size") && w.contains("fallback")),
            "{:?}",
            info.warnings
        );
        assert!(!root_declares_size(r#"<svg xmlns="x"/>"#));
        assert!(root_declares_size(r#"<svg viewBox="0 0 1 1"/>"#));
        assert!(root_declares_size(r#"<svg width="1" height="2"/>"#));

        let p = dir.path().join("binary.svg");
        std::fs::write(&p, [0xffu8, 0xfe, 0x00, 0x80]).unwrap();
        let e = d.inspect(&p, &limits()).unwrap_err();
        assert_eq!(e.code, ErrorCode::MalformedInput);
        assert!(e.message.contains("UTF-8"), "{}", e.message);
    }

    #[test]
    fn cancellation_is_honoured() {
        let e = SvgDecoder::new(&ctx())
            .decode(
                &fixture("vector_simple.svg"),
                FrameSelection::All,
                &limits(),
                &|| true,
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
    }

    #[test]
    fn probe_states_the_policy() {
        let d = SvgDecoder::new(&ctx());
        let p = d.probe();
        assert!(p.available);
        assert_eq!(p.id, EngineId::Resvg);
        assert_eq!(p.version, RESVG_VERSION);
        assert!(p.name.contains("import only"));
        assert!(p.name.contains("system fonts off"));
    }
}
