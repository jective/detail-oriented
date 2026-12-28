//! A small, allocation-light JPEG marker walker.
//!
//! libvips reports pixels but not the facts the capability/lossless contracts need:
//! the exact SOF marker (baseline vs progressive vs arithmetic vs lossless), the sample
//! precision, per-component sampling factors (from which the real chroma subsampling
//! follows — not a guess), the Adobe APP14 colour transform (which decides whether a
//! 4-component JPEG is CMYK or YCCK and whether values are inverted), restart intervals,
//! and the segmented APP1/APP2 metadata blocks.
//!
//! This parser only walks the marker structure; it never decodes entropy-coded data, so it
//! is safe to run on untrusted input and bounded by the file length.

use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::inspect::ChromaSubsampling;

/// Start-of-frame kind, taken from the actual SOF marker byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SofKind {
    /// SOF0 — baseline sequential, Huffman.
    BaselineHuffman,
    /// SOF1 — extended sequential, Huffman.
    ExtendedSequentialHuffman,
    /// SOF2 — progressive, Huffman.
    ProgressiveHuffman,
    /// SOF3 — lossless (sequential), Huffman.
    LosslessHuffman,
    /// SOF5/6/7 — differential sequential/progressive/lossless, Huffman.
    DifferentialHuffman,
    /// SOF9 — extended sequential, arithmetic.
    ExtendedSequentialArithmetic,
    /// SOF10 — progressive, arithmetic.
    ProgressiveArithmetic,
    /// SOF11 — lossless, arithmetic.
    LosslessArithmetic,
    /// SOF13/14/15 — differential, arithmetic.
    DifferentialArithmetic,
}

impl SofKind {
    fn from_marker(m: u8) -> Option<SofKind> {
        Some(match m {
            0xC0 => SofKind::BaselineHuffman,
            0xC1 => SofKind::ExtendedSequentialHuffman,
            0xC2 => SofKind::ProgressiveHuffman,
            0xC3 => SofKind::LosslessHuffman,
            0xC5..=0xC7 => SofKind::DifferentialHuffman,
            0xC9 => SofKind::ExtendedSequentialArithmetic,
            0xCA => SofKind::ProgressiveArithmetic,
            0xCB => SofKind::LosslessArithmetic,
            0xCD..=0xCF => SofKind::DifferentialArithmetic,
            _ => return None,
        })
    }

    /// True for the progressive variants.
    pub fn is_progressive(self) -> bool {
        matches!(
            self,
            SofKind::ProgressiveHuffman | SofKind::ProgressiveArithmetic
        )
    }

    /// True when entropy coding is arithmetic (never eligible for JXL reconstruction, and
    /// not decodable by libjpeg builds without arithmetic support).
    pub fn is_arithmetic(self) -> bool {
        matches!(
            self,
            SofKind::ExtendedSequentialArithmetic
                | SofKind::ProgressiveArithmetic
                | SofKind::LosslessArithmetic
                | SofKind::DifferentialArithmetic
        )
    }

    /// True for the ISO 10918-1 lossless process (a different codec, not "lossless JPEG
    /// transforms"). No engine in this build decodes it.
    pub fn is_lossless_process(self) -> bool {
        matches!(self, SofKind::LosslessHuffman | SofKind::LosslessArithmetic)
    }

    /// Human-readable name for the variant string.
    pub fn label(self) -> &'static str {
        match self {
            SofKind::BaselineHuffman => "baseline",
            SofKind::ExtendedSequentialHuffman => "extended sequential",
            SofKind::ProgressiveHuffman => "progressive",
            SofKind::LosslessHuffman => "lossless (SOF3)",
            SofKind::DifferentialHuffman => "differential",
            SofKind::ExtendedSequentialArithmetic => "extended sequential, arithmetic",
            SofKind::ProgressiveArithmetic => "progressive, arithmetic",
            SofKind::LosslessArithmetic => "lossless, arithmetic",
            SofKind::DifferentialArithmetic => "differential, arithmetic",
        }
    }
}

/// The Adobe APP14 colour transform code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdobeTransform {
    /// 0 — no transform: 3 components are RGB, 4 components are CMYK.
    None,
    /// 1 — YCbCr.
    Ycbcr,
    /// 2 — YCCK.
    Ycck,
    /// Any other value found in the marker.
    Other(u8),
}

/// One frame component as declared in the SOF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SofComponent {
    /// Component identifier byte.
    pub id: u8,
    /// Horizontal sampling factor (1–4).
    pub h: u8,
    /// Vertical sampling factor (1–4).
    pub v: u8,
    /// Quantisation table selector.
    pub tq: u8,
}

/// Everything the marker walk found.
#[derive(Debug, Clone, PartialEq)]
pub struct JpegHeader {
    /// SOF variant.
    pub sof: SofKind,
    /// Sample precision in bits (8 or 12 in practice; 16 for the lossless process).
    pub precision: u8,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels (0 when a DNL marker defines it — reported as malformed here).
    pub height: u32,
    /// Frame components.
    pub components: Vec<SofComponent>,
    /// Restart interval in MCUs from the last DRI marker (0 = none).
    pub restart_interval: u16,
    /// Number of SOS markers (scans).
    pub scan_count: u32,
    /// JFIF APP0 density, if present: (units, x_density, y_density) with units
    /// 0 = aspect ratio only, 1 = per inch, 2 = per cm.
    pub jfif_density: Option<(u8, u16, u16)>,
    /// Adobe APP14 transform, if the marker is present.
    pub adobe_transform: Option<AdobeTransform>,
    /// Concatenated EXIF payload from APP1 `Exif\0\0` (TIFF-structured, prefix removed).
    pub exif: Option<Vec<u8>>,
    /// XMP packet from APP1 `http://ns.adobe.com/xap/1.0/\0`.
    pub xmp: Option<Vec<u8>>,
    /// ICC profile reassembled from the APP2 `ICC_PROFILE\0` chunk sequence.
    pub icc: Option<Vec<u8>>,
    /// IPTC-IIM payload from the APP13 Photoshop 3.0 resource block, if found.
    pub iptc: Option<Vec<u8>>,
    /// COM comment segments.
    pub comments: Vec<Vec<u8>>,
    /// True if an `EOI` marker was seen (a truncated file has none).
    pub saw_eoi: bool,
    /// Warnings ("ICC chunk sequence incomplete", "APP14 transform 5 unknown").
    pub warnings: Vec<String>,
}

impl JpegHeader {
    /// Chroma subsampling implied by the sampling factors.
    ///
    /// Single-component frames are [`ChromaSubsampling::Mono`]. For 3/4-component frames
    /// the ratio of the luma factors to the maximum chroma factors gives the mode; unusual
    /// factor combinations return `None` rather than being forced into a familiar label.
    pub fn chroma(&self) -> Option<ChromaSubsampling> {
        match self.components.len() {
            0 => None,
            1 => Some(ChromaSubsampling::Mono),
            _ => {
                let y = self.components[0];
                let chroma_h = self.components[1..].iter().map(|c| c.h).max().unwrap_or(1);
                let chroma_v = self.components[1..].iter().map(|c| c.v).max().unwrap_or(1);
                if chroma_h == 0 || chroma_v == 0 {
                    return None;
                }
                match (y.h / chroma_h, y.v / chroma_v) {
                    (1, 1) => Some(ChromaSubsampling::Yuv444),
                    (2, 1) => Some(ChromaSubsampling::Yuv422),
                    (2, 2) => Some(ChromaSubsampling::Yuv420),
                    (1, 2) => Some(ChromaSubsampling::Yuv440),
                    (4, 1) => Some(ChromaSubsampling::Yuv411),
                    _ => None,
                }
            }
        }
    }

    /// Eligibility for reversible JPEG XL reconstruction (`JxlEncoderAddJPEGFrame`).
    ///
    /// libjxl requires a Huffman-coded baseline or progressive frame with 8-bit samples and
    /// at most 4 components. Arithmetic coding, the lossless/differential processes and
    /// 12-bit samples are not reconstructible. Restart markers are allowed.
    pub fn jxl_reconstruction_eligible(&self) -> bool {
        matches!(
            self.sof,
            SofKind::BaselineHuffman
                | SofKind::ExtendedSequentialHuffman
                | SofKind::ProgressiveHuffman
        ) && self.precision == 8
            && !self.components.is_empty()
            && self.components.len() <= 4
    }

    /// Reason reconstruction is impossible, for the UI. `None` when eligible.
    pub fn reconstruction_blocker(&self) -> Option<String> {
        if self.jxl_reconstruction_eligible() {
            return None;
        }
        Some(if self.sof.is_arithmetic() {
            "arithmetic-coded JPEG".to_string()
        } else if self.sof.is_lossless_process() {
            "ISO 10918-1 lossless process".to_string()
        } else if self.precision != 8 {
            format!("{}-bit samples", self.precision)
        } else if self.components.len() > 4 {
            format!("{} components", self.components.len())
        } else if self.components.is_empty() {
            "no frame header".to_string()
        } else {
            format!("{} JPEG", self.sof.label())
        })
    }

    /// Variant string for [`do_types::inspect::ImageInfo::variant`].
    pub fn variant(&self) -> String {
        let chroma = match self.chroma() {
            Some(ChromaSubsampling::Yuv444) => "4:4:4",
            Some(ChromaSubsampling::Yuv422) => "4:2:2",
            Some(ChromaSubsampling::Yuv420) => "4:2:0",
            Some(ChromaSubsampling::Yuv440) => "4:4:0",
            Some(ChromaSubsampling::Yuv411) => "4:1:1",
            Some(ChromaSubsampling::Mono) => "monochrome",
            None => "unusual sampling",
        };
        let mut s = format!(
            "{} JPEG, {}-bit, {} component{}, {chroma}, {} scan{}",
            self.sof.label(),
            self.precision,
            self.components.len(),
            if self.components.len() == 1 { "" } else { "s" },
            self.scan_count,
            if self.scan_count == 1 { "" } else { "s" }
        );
        if self.restart_interval > 0 {
            s.push_str(&format!(", restart every {} MCU", self.restart_interval));
        }
        if let Some(t) = self.adobe_transform {
            s.push_str(match t {
                AdobeTransform::None => ", Adobe APP14 transform 0",
                AdobeTransform::Ycbcr => ", Adobe APP14 YCbCr",
                AdobeTransform::Ycck => ", Adobe APP14 YCCK",
                AdobeTransform::Other(_) => ", Adobe APP14 (unknown transform)",
            });
        }
        s
    }

    /// True when the samples of a 4-component JPEG are Adobe-inverted (as written by
    /// Photoshop): CMYK/YCCK JPEGs carrying an Adobe APP14 marker store inverted ink
    /// values, which the decoder must undo.
    pub fn adobe_inverted_cmyk(&self) -> bool {
        self.components.len() == 4 && self.adobe_transform.is_some()
    }
}

/// Walk the marker structure of a JPEG file.
///
/// Stops after the last scan's `EOI`, or at the end of the buffer. Entropy-coded data is
/// skipped by scanning for the next marker, honouring stuffed `FF 00` bytes and RSTn.
pub fn parse(bytes: &[u8]) -> DoResult<JpegHeader> {
    let malformed = |m: &str| DoError::new(ErrorCode::MalformedInput, format!("JPEG: {m}"));
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return Err(malformed("missing SOI marker"));
    }

    let mut h = JpegHeader {
        sof: SofKind::BaselineHuffman,
        precision: 0,
        width: 0,
        height: 0,
        components: Vec::new(),
        restart_interval: 0,
        scan_count: 0,
        jfif_density: None,
        adobe_transform: None,
        exif: None,
        xmp: None,
        icc: None,
        iptc: None,
        comments: Vec::new(),
        saw_eoi: false,
        warnings: Vec::new(),
    };
    let mut saw_sof = false;
    let mut icc_chunks: Vec<(u8, u8, Vec<u8>)> = Vec::new();

    let mut p = 2usize;
    while p + 1 < bytes.len() {
        if bytes[p] != 0xFF {
            // Resynchronise: fill bytes between segments are legal only as 0xFF padding.
            p += 1;
            continue;
        }
        let mut marker = bytes[p + 1];
        // Any number of 0xFF fill bytes may precede the marker code.
        let mut q = p + 1;
        while marker == 0xFF && q + 1 < bytes.len() {
            q += 1;
            marker = bytes[q];
        }
        p = q + 1;

        match marker {
            0xD8 => continue, // another SOI (nested thumbnail) — ignore
            0xD9 => {
                h.saw_eoi = true;
                break;
            }
            0x01 | 0xD0..=0xD7 => continue, // TEM, RSTn: no payload
            _ => {}
        }

        if p + 2 > bytes.len() {
            h.warnings.push("truncated segment length".into());
            break;
        }
        let seg_len = u16::from_be_bytes([bytes[p], bytes[p + 1]]) as usize;
        if seg_len < 2 {
            return Err(malformed("segment length below 2"));
        }
        let data_start = p + 2;
        let data_end = data_start
            .checked_add(seg_len - 2)
            .ok_or_else(|| malformed("segment length overflow"))?;
        if data_end > bytes.len() {
            h.warnings.push(format!("segment 0x{marker:02X} truncated"));
            break;
        }
        let data = &bytes[data_start..data_end];

        if let Some(kind) = SofKind::from_marker(marker) {
            if saw_sof {
                // Multi-frame (hierarchical) JPEG: the first frame header is the one that
                // describes the image we decode.
                h.warnings.push("multiple SOF markers".into());
            } else {
                if data.len() < 6 {
                    return Err(malformed("SOF segment too short"));
                }
                h.sof = kind;
                h.precision = data[0];
                h.height = u16::from_be_bytes([data[1], data[2]]) as u32;
                h.width = u16::from_be_bytes([data[3], data[4]]) as u32;
                let nc = data[5] as usize;
                if data.len() < 6 + nc * 3 {
                    return Err(malformed("SOF component list truncated"));
                }
                for i in 0..nc {
                    let o = 6 + i * 3;
                    h.components.push(SofComponent {
                        id: data[o],
                        h: data[o + 1] >> 4,
                        v: data[o + 1] & 0x0F,
                        tq: data[o + 2],
                    });
                }
                saw_sof = true;
            }
            p = data_end;
            continue;
        }

        match marker {
            0xDD => {
                if data.len() >= 2 {
                    h.restart_interval = u16::from_be_bytes([data[0], data[1]]);
                }
            }
            0xE0 => {
                if data.starts_with(b"JFIF\0") && data.len() >= 14 {
                    h.jfif_density = Some((
                        data[7],
                        u16::from_be_bytes([data[8], data[9]]),
                        u16::from_be_bytes([data[10], data[11]]),
                    ));
                }
            }
            0xE1 => {
                if data.starts_with(b"Exif\0\0") {
                    let payload = &data[6..];
                    match &mut h.exif {
                        // Multi-segment EXIF is rare but legal; concatenate in order.
                        Some(v) => v.extend_from_slice(payload),
                        None => h.exif = Some(payload.to_vec()),
                    }
                } else if data.starts_with(b"http://ns.adobe.com/xap/1.0/\0") {
                    let payload = &data[29..];
                    if h.xmp.is_none() {
                        h.xmp = Some(payload.to_vec());
                    }
                }
            }
            0xE2 => {
                if data.starts_with(b"ICC_PROFILE\0") && data.len() >= 14 {
                    icc_chunks.push((data[12], data[13], data[14..].to_vec()));
                }
            }
            0xED => {
                if data.starts_with(b"Photoshop 3.0\0") {
                    if let Some(iptc) = extract_iptc_8bim(&data[14..]) {
                        h.iptc = Some(iptc);
                    }
                }
            }
            0xEE => {
                if data.starts_with(b"Adobe") && data.len() >= 12 {
                    h.adobe_transform = Some(match data[11] {
                        0 => AdobeTransform::None,
                        1 => AdobeTransform::Ycbcr,
                        2 => AdobeTransform::Ycck,
                        other => {
                            h.warnings
                                .push(format!("Adobe APP14 transform {other} is not defined"));
                            AdobeTransform::Other(other)
                        }
                    });
                }
            }
            0xFE => h.comments.push(data.to_vec()),
            0xDA => {
                h.scan_count += 1;
                // Skip entropy-coded data: advance to the next marker that is not a
                // stuffed byte (FF 00) and not a restart marker (FF D0..FF D7).
                let mut s = data_end;
                while s + 1 < bytes.len() {
                    if bytes[s] == 0xFF {
                        let m = bytes[s + 1];
                        if m != 0x00 && m != 0xFF && !(0xD0..=0xD7).contains(&m) {
                            break;
                        }
                    }
                    s += 1;
                }
                p = s;
                continue;
            }
            _ => {}
        }
        p = data_end;
    }

    if !saw_sof {
        return Err(malformed("no SOF marker found"));
    }
    if h.width == 0 || h.height == 0 {
        return Err(malformed(
            "frame dimensions are zero (DNL-defined height is not supported)",
        ));
    }
    if !h.saw_eoi {
        h.warnings
            .push("no EOI marker: the file is truncated".into());
    }

    // Reassemble the ICC profile from its numbered chunks.
    if !icc_chunks.is_empty() {
        let total = icc_chunks[0].1;
        icc_chunks.sort_by_key(|c| c.0);
        let complete = total as usize == icc_chunks.len()
            && icc_chunks
                .iter()
                .enumerate()
                .all(|(i, c)| c.0 as usize == i + 1);
        if !complete {
            h.warnings.push(format!(
                "ICC_PROFILE chunk sequence incomplete: {} of {} present",
                icc_chunks.len(),
                total
            ));
        }
        let mut icc = Vec::new();
        for c in &icc_chunks {
            icc.extend_from_slice(&c.2);
        }
        if !icc.is_empty() {
            h.icc = Some(icc);
        }
    }

    Ok(h)
}

/// Pull the IPTC-IIM (`8BIM` resource 0x0404) payload out of a Photoshop APP13 block.
fn extract_iptc_8bim(mut d: &[u8]) -> Option<Vec<u8>> {
    while d.len() >= 12 {
        if &d[0..4] != b"8BIM" {
            return None;
        }
        let id = u16::from_be_bytes([d[4], d[5]]);
        // Pascal-style name, padded to an even length.
        let name_len = d[6] as usize;
        let name_field = 1 + name_len;
        let name_field = name_field + (name_field % 2);
        let after_name = 6 + name_field;
        if after_name + 4 > d.len() {
            return None;
        }
        let size = u32::from_be_bytes([
            d[after_name],
            d[after_name + 1],
            d[after_name + 2],
            d[after_name + 3],
        ]) as usize;
        let body = after_name + 4;
        if body + size > d.len() {
            return None;
        }
        if id == 0x0404 {
            return Some(d[body..body + size].to_vec());
        }
        let padded = size + (size % 2);
        if body + padded > d.len() {
            return None;
        }
        d = &d[body + padded..];
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal but structurally valid JPEG: SOI, optional APPn, SOF, SOS with a
    /// tiny entropy payload, EOI.
    fn synth(
        sof_marker: u8,
        precision: u8,
        comps: &[(u8, u8, u8)],
        extra: &[(u8, Vec<u8>)],
    ) -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8];
        for (m, d) in extra {
            v.push(0xFF);
            v.push(*m);
            v.extend_from_slice(&((d.len() + 2) as u16).to_be_bytes());
            v.extend_from_slice(d);
        }
        let mut sof = vec![precision];
        sof.extend_from_slice(&17u16.to_be_bytes()); // height
        sof.extend_from_slice(&33u16.to_be_bytes()); // width
        sof.push(comps.len() as u8);
        for (id, h, vv) in comps {
            sof.push(*id);
            sof.push((h << 4) | vv);
            sof.push(0);
        }
        v.push(0xFF);
        v.push(sof_marker);
        v.extend_from_slice(&((sof.len() + 2) as u16).to_be_bytes());
        v.extend_from_slice(&sof);
        // SOS
        let sos = vec![1u8, comps[0].0, 0x00, 0, 63, 0];
        v.push(0xFF);
        v.push(0xDA);
        v.extend_from_slice(&((sos.len() + 2) as u16).to_be_bytes());
        v.extend_from_slice(&sos);
        // entropy data with a stuffed byte and a restart marker
        v.extend_from_slice(&[0x12, 0xFF, 0x00, 0x34, 0xFF, 0xD0, 0x56]);
        v.extend_from_slice(&[0xFF, 0xD9]);
        v
    }

    #[test]
    fn rejects_non_jpeg_and_truncation() {
        assert_eq!(
            parse(b"not a jpeg").unwrap_err().code,
            ErrorCode::MalformedInput
        );
        assert_eq!(parse(&[]).unwrap_err().code, ErrorCode::MalformedInput);
        // SOI only: no SOF
        assert_eq!(
            parse(&[0xFF, 0xD8, 0xFF, 0xD9]).unwrap_err().code,
            ErrorCode::MalformedInput
        );
    }

    #[test]
    fn baseline_420_three_components() {
        let b = synth(0xC0, 8, &[(1, 2, 2), (2, 1, 1), (3, 1, 1)], &[]);
        let h = parse(&b).unwrap();
        assert_eq!(h.sof, SofKind::BaselineHuffman);
        assert!(!h.sof.is_progressive());
        assert_eq!(h.precision, 8);
        assert_eq!((h.width, h.height), (33, 17));
        assert_eq!(h.chroma(), Some(ChromaSubsampling::Yuv420));
        assert_eq!(h.scan_count, 1);
        assert!(h.saw_eoi);
        assert!(h.jxl_reconstruction_eligible());
        assert_eq!(h.reconstruction_blocker(), None);
        assert!(h.variant().contains("4:2:0"), "{}", h.variant());
    }

    #[test]
    fn sampling_factors_map_to_every_supported_mode() {
        let cases = [
            ((1, 1), ChromaSubsampling::Yuv444),
            ((2, 1), ChromaSubsampling::Yuv422),
            ((2, 2), ChromaSubsampling::Yuv420),
            ((1, 2), ChromaSubsampling::Yuv440),
            ((4, 1), ChromaSubsampling::Yuv411),
        ];
        for ((yh, yv), want) in cases {
            let b = synth(0xC0, 8, &[(1, yh, yv), (2, 1, 1), (3, 1, 1)], &[]);
            assert_eq!(parse(&b).unwrap().chroma(), Some(want), "{yh}x{yv}");
        }
        // grayscale
        let b = synth(0xC0, 8, &[(1, 1, 1)], &[]);
        assert_eq!(parse(&b).unwrap().chroma(), Some(ChromaSubsampling::Mono));
        // unusual factors are not forced into a familiar label
        let b = synth(0xC0, 8, &[(1, 3, 1), (2, 1, 1), (3, 1, 1)], &[]);
        assert_eq!(parse(&b).unwrap().chroma(), None);
    }

    #[test]
    fn progressive_and_arithmetic_eligibility() {
        let prog = parse(&synth(0xC2, 8, &[(1, 1, 1)], &[])).unwrap();
        assert!(prog.sof.is_progressive());
        assert!(prog.jxl_reconstruction_eligible());

        let arith = parse(&synth(0xCA, 8, &[(1, 1, 1)], &[])).unwrap();
        assert!(arith.sof.is_arithmetic());
        assert!(!arith.jxl_reconstruction_eligible());
        assert_eq!(
            arith.reconstruction_blocker().unwrap(),
            "arithmetic-coded JPEG"
        );

        let twelve = parse(&synth(0xC1, 12, &[(1, 1, 1)], &[])).unwrap();
        assert!(!twelve.jxl_reconstruction_eligible());
        assert_eq!(twelve.reconstruction_blocker().unwrap(), "12-bit samples");

        let lossless = parse(&synth(0xC3, 8, &[(1, 1, 1)], &[])).unwrap();
        assert!(lossless.sof.is_lossless_process());
        assert!(!lossless.jxl_reconstruction_eligible());
    }

    #[test]
    fn jfif_density_and_adobe_transform_and_comment() {
        let mut jfif = b"JFIF\0".to_vec();
        jfif.extend_from_slice(&[1, 2]); // version
        jfif.push(1); // units = per inch
        jfif.extend_from_slice(&300u16.to_be_bytes());
        jfif.extend_from_slice(&150u16.to_be_bytes());
        jfif.extend_from_slice(&[0, 0]); // thumbnail
        let mut adobe = b"Adobe".to_vec();
        adobe.extend_from_slice(&[0x00, 0x64, 0, 0, 0, 0]);
        adobe.push(2); // YCCK
        let b = synth(
            0xC0,
            8,
            &[(1, 1, 1), (2, 1, 1), (3, 1, 1), (4, 1, 1)],
            &[(0xE0, jfif), (0xEE, adobe), (0xFE, b"a comment".to_vec())],
        );
        let h = parse(&b).unwrap();
        assert_eq!(h.jfif_density, Some((1, 300, 150)));
        assert_eq!(h.adobe_transform, Some(AdobeTransform::Ycck));
        assert!(h.adobe_inverted_cmyk());
        assert_eq!(h.comments, vec![b"a comment".to_vec()]);
        assert_eq!(h.components.len(), 4);
        assert!(h.jxl_reconstruction_eligible(), "4 components is allowed");
    }

    #[test]
    fn exif_xmp_and_multi_chunk_icc() {
        let mut exif = b"Exif\0\0".to_vec();
        exif.extend_from_slice(b"II*\0\x08\0\0\0");
        let mut xmp = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
        xmp.extend_from_slice(b"<x:xmpmeta/>");
        let mut icc1 = b"ICC_PROFILE\0".to_vec();
        icc1.extend_from_slice(&[1, 2]);
        icc1.extend_from_slice(b"AAAA");
        let mut icc2 = b"ICC_PROFILE\0".to_vec();
        icc2.extend_from_slice(&[2, 2]);
        icc2.extend_from_slice(b"BBBB");
        let b = synth(
            0xC0,
            8,
            &[(1, 1, 1)],
            &[(0xE1, exif), (0xE1, xmp), (0xE2, icc1), (0xE2, icc2)],
        );
        let h = parse(&b).unwrap();
        assert_eq!(h.exif.unwrap(), b"II*\0\x08\0\0\0".to_vec());
        assert_eq!(h.xmp.unwrap(), b"<x:xmpmeta/>".to_vec());
        assert_eq!(h.icc.unwrap(), b"AAAABBBB".to_vec());
        assert!(h.warnings.is_empty(), "{:?}", h.warnings);
    }

    #[test]
    fn incomplete_icc_sequence_warns_but_still_parses() {
        let mut icc1 = b"ICC_PROFILE\0".to_vec();
        icc1.extend_from_slice(&[1, 3]);
        icc1.extend_from_slice(b"AAAA");
        let b = synth(0xC0, 8, &[(1, 1, 1)], &[(0xE2, icc1)]);
        let h = parse(&b).unwrap();
        assert_eq!(h.icc.unwrap(), b"AAAA".to_vec());
        assert!(h.warnings.iter().any(|w| w.contains("incomplete")));
    }

    #[test]
    fn restart_interval_and_multiple_scans() {
        let dri = vec![0x00, 0x08];
        let mut b = synth(0xC2, 8, &[(1, 1, 1)], &[(0xDD, dri)]);
        // append a second scan before EOI
        b.truncate(b.len() - 2);
        b.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 1, 1, 0x00, 0, 63, 0]);
        b.extend_from_slice(&[0x99, 0xFF, 0xD9]);
        let h = parse(&b).unwrap();
        assert_eq!(h.restart_interval, 8);
        assert_eq!(h.scan_count, 2);
        assert!(
            h.variant().contains("restart every 8 MCU"),
            "{}",
            h.variant()
        );
    }

    #[test]
    fn truncated_stream_warns_and_never_panics() {
        let full = synth(0xC0, 8, &[(1, 2, 2), (2, 1, 1), (3, 1, 1)], &[]);
        for cut in 4..full.len() {
            // Must either parse (with a truncation warning) or return MalformedInput.
            match parse(&full[..cut]) {
                Ok(h) => assert!(!h.saw_eoi || cut == full.len()),
                Err(e) => assert_eq!(e.code, ErrorCode::MalformedInput),
            }
        }
    }

    #[test]
    fn absurd_segment_length_is_rejected() {
        let b = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x01];
        assert_eq!(parse(&b).unwrap_err().code, ErrorCode::MalformedInput);
    }

    #[test]
    fn iptc_8bim_extraction() {
        let mut app13 = b"Photoshop 3.0\0".to_vec();
        app13.extend_from_slice(b"8BIM");
        app13.extend_from_slice(&0x03EDu16.to_be_bytes()); // resolution info, skipped
        app13.extend_from_slice(&[0, 0]); // empty pascal name, padded
        app13.extend_from_slice(&2u32.to_be_bytes());
        app13.extend_from_slice(&[0xAA, 0xBB]);
        app13.extend_from_slice(b"8BIM");
        app13.extend_from_slice(&0x0404u16.to_be_bytes());
        app13.extend_from_slice(&[0, 0]);
        app13.extend_from_slice(&3u32.to_be_bytes());
        app13.extend_from_slice(&[1, 2, 3]);
        let b = synth(0xC0, 8, &[(1, 1, 1)], &[(0xED, app13)]);
        let h = parse(&b).unwrap();
        assert_eq!(h.iptc.unwrap(), vec![1, 2, 3]);
    }
}
