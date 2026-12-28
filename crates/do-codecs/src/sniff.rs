//! Magic-byte format detection. Content is authoritative; the file extension is only used
//! for TGA, which has no leading magic (its signature, when present at all, is a 18-byte
//! footer), and to disambiguate PNG from APNG only when the caller cannot afford the
//! `acTL` scan.
//!
//! Every arm here is exercised by `tests/sniff.rs` against real encoded bytes.

use do_types::format::Format;

/// Longest prefix any rule inspects (ISOBMFF brand lists and the APNG `acTL` scan read
/// more, but degrade gracefully on short buffers).
pub const MAX_SNIFF_BYTES: usize = 64 * 1024;

/// Detect the container format from the leading bytes of a file.
///
/// Returns `None` when nothing matches; callers then report
/// [`do_types::error::ErrorCode::UnrecognizedInput`].
pub fn sniff(bytes: &[u8]) -> Option<Format> {
    if bytes.len() < 2 {
        return None;
    }
    // --- fixed short signatures -------------------------------------------------------
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some(Format::Jpeg);
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(if has_actl(bytes) {
            Format::Apng
        } else {
            Format::Png
        });
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(Format::Gif);
    }
    if bytes.starts_with(b"BM") {
        return Some(Format::Bmp);
    }
    if bytes.starts_with(b"qoif") {
        return Some(Format::Qoi);
    }
    if bytes.starts_with(b"8BPS") {
        // 8BPS with version 1 = PSD, version 2 = PSB. Both report as Psd; the decoder
        // rejects PSB with UnsupportedVariant.
        return Some(Format::Psd);
    }
    if bytes.starts_with(&[0x76, 0x2F, 0x31, 0x01]) {
        return Some(Format::Exr);
    }
    // ICO / CUR directory: reserved=0, type=1 (icon) or 2 (cursor), count >= 1.
    if bytes.len() >= 6
        && bytes[0] == 0
        && bytes[1] == 0
        && (bytes[2] == 1 || bytes[2] == 2)
        && bytes[3] == 0
        && u16::from_le_bytes([bytes[4], bytes[5]]) >= 1
    {
        return Some(Format::Ico);
    }
    // --- RIFF / WEBP -----------------------------------------------------------------
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(Format::Webp);
    }
    // --- TIFF (and TIFF-based RAW, which stays Tiff here; RAW is a separate contract) --
    if bytes.len() >= 4
        && (bytes.starts_with(&[0x49, 0x49, 0x2A, 0x00])
            || bytes.starts_with(&[0x4D, 0x4D, 0x00, 0x2A])
            || bytes.starts_with(&[0x49, 0x49, 0x2B, 0x00])   // BigTIFF little-endian
            || bytes.starts_with(&[0x4D, 0x4D, 0x00, 0x2B]))
    // BigTIFF big-endian
    {
        return Some(Format::Tiff);
    }
    // --- JPEG XL ---------------------------------------------------------------------
    // Bare codestream signature, and the ISOBMFF-style container signature box.
    if bytes.starts_with(&[0xFF, 0x0A]) {
        return Some(Format::Jxl);
    }
    if bytes.len() >= 12
        && bytes.starts_with(&[
            0x00, 0x00, 0x00, 0x0C, 0x4A, 0x58, 0x4C, 0x20, 0x0D, 0x0A, 0x87, 0x0A,
        ])
    {
        return Some(Format::Jxl);
    }
    // --- JPEG 2000 -------------------------------------------------------------------
    // JP2 family signature box, and the raw J2K codestream SOC+SIZ marker pair.
    if bytes.len() >= 12 && bytes[4..8] == *b"jP  " && bytes[8..12] == [0x0D, 0x0A, 0x87, 0x0A] {
        return Some(Format::Jp2);
    }
    if bytes.starts_with(&[0xFF, 0x4F, 0xFF, 0x51]) {
        return Some(Format::Jp2);
    }
    // --- ISOBMFF brands: AVIF / HEIC / HEIF ------------------------------------------
    if let Some(f) = sniff_isobmff(bytes) {
        return Some(f);
    }
    // --- PNM family ------------------------------------------------------------------
    if let Some(f) = sniff_pnm(bytes) {
        return Some(f);
    }
    // --- SVG (XML sniff) -------------------------------------------------------------
    if sniff_svg(bytes) {
        return Some(Format::Svg);
    }
    None
}

/// Detect using content first, then fall back to the extension for formats that cannot be
/// recognised from a prefix (TGA) or that share a prefix (SVGZ, which is gzip).
pub fn sniff_with_extension(bytes: &[u8], extension: Option<&str>) -> Option<Format> {
    if let Some(f) = sniff(bytes) {
        return Some(f);
    }
    let ext = extension?.to_ascii_lowercase();
    // TGA: 18-byte footer signature (v2), else accept the extension with a plausible header.
    if matches!(ext.as_str(), "tga" | "tpic") && looks_like_tga(bytes) {
        return Some(Format::Tga);
    }
    // gzip-compressed SVG.
    if ext == "svgz" && bytes.starts_with(&[0x1F, 0x8B]) {
        return Some(Format::Svg);
    }
    // Camera RAW containers that are not TIFF-based (CR3/RAF/…). Recorded as excluded;
    // the registry reports no decoder.
    if Format::CameraRaw.extensions().contains(&ext.as_str()) {
        return Some(Format::CameraRaw);
    }
    None
}

/// TGA heuristic: the v2 footer signature, or a v1 header whose fixed fields are legal.
///
/// TGA has no leading magic, so a positive answer here is only trusted when the extension
/// already said TGA (see [`sniff_with_extension`]).
pub fn looks_like_tga(bytes: &[u8]) -> bool {
    if bytes.len() >= 26 && bytes[bytes.len() - 18..bytes.len() - 2] == *b"TRUEVISION-XFILE" {
        return true;
    }
    if bytes.len() < 18 {
        return false;
    }
    let color_map_type = bytes[1];
    let image_type = bytes[2];
    let depth = bytes[16];
    matches!(color_map_type, 0 | 1)
        && matches!(image_type, 0 | 1 | 2 | 3 | 9 | 10 | 11)
        && matches!(depth, 8 | 15 | 16 | 24 | 32)
}

/// True if a PNG stream declares an animation control chunk before the first `IDAT`.
///
/// Per the APNG spec `acTL` must precede `IDAT`, so the scan stops there and never walks
/// the whole file.
pub fn has_actl(bytes: &[u8]) -> bool {
    let mut pos = 8usize; // after the PNG signature
    let limit = bytes.len().min(MAX_SNIFF_BYTES);
    while pos + 8 <= limit {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let kind = &bytes[pos + 4..pos + 8];
        if kind == b"acTL" {
            return true;
        }
        if kind == b"IDAT" || kind == b"IEND" {
            return false;
        }
        // 4 length + 4 type + data + 4 CRC
        let Some(next) = pos.checked_add(12).and_then(|p| p.checked_add(len)) else {
            return false;
        };
        pos = next;
    }
    false
}

/// Parse the ISOBMFF `ftyp` box and classify by brand.
///
/// AVIF uses `avif`/`avis`; HEIC uses `heic`/`heix`/`heim`/`heis`/`hevc`/`hevx`; generic
/// HEIF uses `mif1`/`msf1`. `mif1` files can hold AV1 too, so the compatible-brand list is
/// scanned for an AVIF brand before falling back to HEIF.
pub fn sniff_isobmff(bytes: &[u8]) -> Option<Format> {
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return None;
    }
    let box_size = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    // Major brand plus the compatible-brand list, bounded by the box and the buffer.
    let end = box_size.clamp(12, bytes.len().min(4096));
    let mut brands = Vec::new();
    let mut p = 8usize;
    while p + 4 <= end {
        brands.push(&bytes[p..p + 4]);
        p += 4;
    }
    let has = |b: &[u8]| brands.contains(&b);
    if has(b"avif") || has(b"avis") || has(b"av01") {
        return Some(Format::Avif);
    }
    if has(b"heic") || has(b"heix") || has(b"heim") || has(b"heis") || has(b"hevc") || has(b"hevx")
    {
        return Some(Format::Heif);
    }
    if has(b"mif1") || has(b"msf1") || has(b"mif2") {
        return Some(Format::Heif);
    }
    None
}

/// PNM family: `P1`–`P6` (Netpbm), `P7` (PAM), `PF`/`Pf` (Portable Float Map).
///
/// The byte after the magic must be ASCII whitespace, which keeps `P4` from matching
/// arbitrary binary data.
pub fn sniff_pnm(bytes: &[u8]) -> Option<Format> {
    if bytes.len() < 3 || bytes[0] != b'P' {
        return None;
    }
    let ok_kind = matches!(bytes[1], b'1'..=b'7' | b'F' | b'f');
    let ok_sep = matches!(bytes[2], b' ' | b'\t' | b'\r' | b'\n');
    if ok_kind && ok_sep {
        Some(Format::Pnm)
    } else {
        None
    }
}

/// SVG sniff: skip a UTF-8/UTF-16 BOM and leading whitespace, then require an XML
/// declaration, a doctype, a comment, or an `<svg` root within the first 1 KiB.
pub fn sniff_svg(bytes: &[u8]) -> bool {
    let mut b = bytes;
    if b.starts_with(&[0xEF, 0xBB, 0xBF]) {
        b = &b[3..];
    }
    let head = &b[..b.len().min(1024)];
    let text = String::from_utf8_lossy(head);
    let t = text.trim_start();
    if t.is_empty() {
        return false;
    }
    if !(t.starts_with("<?xml")
        || t.starts_with("<!DOCTYPE")
        || t.starts_with("<!--")
        || t.starts_with("<svg")
        || t.starts_with("<SVG"))
    {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    lower.contains("<svg")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_and_empty_buffers_are_none() {
        assert_eq!(sniff(&[]), None);
        assert_eq!(sniff(&[0xFF]), None);
        assert_eq!(sniff(&[0, 0, 0, 0, 0, 0, 0, 0]), None);
    }

    #[test]
    fn fixed_signatures() {
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some(Format::Jpeg));
        assert_eq!(sniff(b"GIF89a\0\0"), Some(Format::Gif));
        assert_eq!(sniff(b"GIF87a\0\0"), Some(Format::Gif));
        assert_eq!(sniff(b"BM\0\0\0\0"), Some(Format::Bmp));
        assert_eq!(sniff(b"qoif\0\0\0\0"), Some(Format::Qoi));
        assert_eq!(sniff(b"8BPS\0\x01\0\0"), Some(Format::Psd));
        assert_eq!(sniff(&[0x76, 0x2F, 0x31, 0x01, 0, 0]), Some(Format::Exr));
        assert_eq!(sniff(&[0xFF, 0x0A, 0, 0]), Some(Format::Jxl));
        assert_eq!(sniff(&[0xFF, 0x4F, 0xFF, 0x51]), Some(Format::Jp2));
    }

    #[test]
    fn tiff_both_endians_and_bigtiff() {
        assert_eq!(sniff(&[0x49, 0x49, 0x2A, 0x00]), Some(Format::Tiff));
        assert_eq!(sniff(&[0x4D, 0x4D, 0x00, 0x2A]), Some(Format::Tiff));
        assert_eq!(sniff(&[0x49, 0x49, 0x2B, 0x00]), Some(Format::Tiff));
        assert_eq!(sniff(&[0x4D, 0x4D, 0x00, 0x2B]), Some(Format::Tiff));
    }

    #[test]
    fn ico_and_cur_directories() {
        assert_eq!(sniff(&[0, 0, 1, 0, 1, 0]), Some(Format::Ico));
        assert_eq!(sniff(&[0, 0, 2, 0, 3, 0]), Some(Format::Ico));
        // count == 0 is not a valid directory
        assert_eq!(sniff(&[0, 0, 1, 0, 0, 0]), None);
    }

    #[test]
    fn riff_webp_only_with_webp_fourcc() {
        let mut b = b"RIFF\x00\x00\x00\x00WEBPVP8 ".to_vec();
        assert_eq!(sniff(&b), Some(Format::Webp));
        b[8..12].copy_from_slice(b"AVI ");
        assert_eq!(sniff(&b), None);
    }

    #[test]
    fn jxl_container_signature_box() {
        let b = [
            0x00, 0x00, 0x00, 0x0C, 0x4A, 0x58, 0x4C, 0x20, 0x0D, 0x0A, 0x87, 0x0A, 0, 0,
        ];
        assert_eq!(sniff(&b), Some(Format::Jxl));
    }

    #[test]
    fn jp2_signature_box() {
        let mut b = vec![0x00, 0x00, 0x00, 0x0C];
        b.extend_from_slice(b"jP  ");
        b.extend_from_slice(&[0x0D, 0x0A, 0x87, 0x0A]);
        assert_eq!(sniff(&b), Some(Format::Jp2));
    }

    fn ftyp(major: &[u8], compat: &[&[u8]]) -> Vec<u8> {
        let size = 8 + 4 + 4 * compat.len();
        let mut v = (size as u32).to_be_bytes().to_vec();
        v.extend_from_slice(b"ftyp");
        v.extend_from_slice(major);
        for c in compat {
            v.extend_from_slice(c);
        }
        v
    }

    #[test]
    fn isobmff_brands() {
        assert_eq!(
            sniff(&ftyp(b"avif", &[b"mif1", b"miaf"])),
            Some(Format::Avif)
        );
        assert_eq!(sniff(&ftyp(b"avis", &[b"avif"])), Some(Format::Avif));
        assert_eq!(sniff(&ftyp(b"heic", &[b"mif1"])), Some(Format::Heif));
        assert_eq!(sniff(&ftyp(b"heix", &[])), Some(Format::Heif));
        assert_eq!(sniff(&ftyp(b"mif1", &[b"miaf"])), Some(Format::Heif));
        // mif1 major brand with an avif compatible brand is AVIF
        assert_eq!(sniff(&ftyp(b"mif1", &[b"avif"])), Some(Format::Avif));
        assert_eq!(sniff(&ftyp(b"qt  ", &[])), None);
    }

    #[test]
    fn pnm_variants() {
        for k in [b'1', b'2', b'3', b'4', b'5', b'6', b'7', b'F', b'f'] {
            let b = [b'P', k, b'\n', b'1'];
            assert_eq!(sniff(&b), Some(Format::Pnm), "P{}", k as char);
        }
        // no whitespace separator → not PNM
        assert_eq!(sniff(b"P6x"), None);
        assert_eq!(sniff(b"P9 "), None);
    }

    #[test]
    fn svg_needs_xml_and_svg_tag() {
        assert_eq!(
            sniff(br#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg"/>"#),
            Some(Format::Svg)
        );
        assert_eq!(
            sniff(b"  <svg width='1' height='1'></svg>"),
            Some(Format::Svg)
        );
        assert_eq!(sniff(b"<?xml version=\"1.0\"?><rss/>"), None);
        assert_eq!(sniff(b"<html><body/></html>"), None);
    }

    #[test]
    fn apng_detected_by_actl_before_idat() {
        // signature + IHDR(13) + acTL(8) + IDAT
        let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
        let push = |b: &mut Vec<u8>, kind: &[u8], data: &[u8]| {
            b.extend_from_slice(&(data.len() as u32).to_be_bytes());
            b.extend_from_slice(kind);
            b.extend_from_slice(data);
            b.extend_from_slice(&[0, 0, 0, 0]);
        };
        push(&mut b, b"IHDR", &[0u8; 13]);
        let still = b.clone();
        push(&mut b, b"acTL", &[0u8; 8]);
        push(&mut b, b"IDAT", &[0u8; 4]);
        assert_eq!(sniff(&b), Some(Format::Apng));

        let mut s = still;
        push(&mut s, b"IDAT", &[0u8; 4]);
        push(&mut s, b"IEND", &[]);
        assert_eq!(sniff(&s), Some(Format::Png));
    }

    #[test]
    fn actl_scan_does_not_overflow_on_absurd_lengths() {
        let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
        b.extend_from_slice(&u32::MAX.to_be_bytes());
        b.extend_from_slice(b"junk");
        assert!(!has_actl(&b));
        assert_eq!(sniff(&b), Some(Format::Png));
    }

    #[test]
    fn tga_by_extension_and_footer() {
        let mut b = vec![0u8; 40];
        b[1] = 0;
        b[2] = 2;
        b[16] = 32;
        assert!(looks_like_tga(&b));
        assert_eq!(sniff(&b), None, "TGA has no leading magic");
        assert_eq!(sniff_with_extension(&b, Some("tga")), Some(Format::Tga));
        assert_eq!(sniff_with_extension(&b, Some("bin")), None);

        let mut f = vec![0u8; 30];
        f[2] = 99; // illegal image type
        f.extend_from_slice(b"TRUEVISION-XFILE\0\0");
        assert!(looks_like_tga(&f));
    }

    #[test]
    fn extension_fallback_for_camera_raw_and_svgz() {
        assert_eq!(
            sniff_with_extension(&[0x1F, 0x8B, 0x08, 0x00], Some("svgz")),
            Some(Format::Svg)
        );
        assert_eq!(
            sniff_with_extension(&[0u8; 32], Some("cr3")),
            Some(Format::CameraRaw)
        );
    }
}
