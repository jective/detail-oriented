//! Writing the PNG files the libjxl reference tools read, and reading the raw distance
//! map they write.
//!
//! The reference tools take file paths, not pipes, so both sides of every comparison are
//! materialised as PNG in a scratch subdirectory. The convention (documented in
//! `docs/user/metrics.md`) is:
//!
//! * colour type RGB, no alpha — transparency is composited first, so the tool never sees
//!   an alpha channel it would interpret on its own,
//! * bit depth 8 or 16, matching the depth of the buffer that came out of the display
//!   pipeline (never upscaled, never truncated),
//! * an `sRGB` chunk with rendering intent 0 (perceptual), so `butteraugli_main` converts
//!   from a stated colour space instead of assuming one,
//! * identical geometry on both sides, enforced before either file is written.

use do_types::error::{DoError, DoResult, ErrorCode};
use std::io::BufWriter;
use std::path::Path;

use crate::image::Rgb;

/// Write an opaque RGB image as an sRGB-tagged PNG at its own bit depth.
pub fn write_rgb(path: &Path, img: &Rgb) -> DoResult<()> {
    let file = std::fs::File::create(path).map_err(|e| {
        DoError::new(
            ErrorCode::Io,
            format!("could not create {}: {e}", path.display()),
        )
    })?;
    let mut enc = png::Encoder::new(BufWriter::new(file), img.width, img.height);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(if img.depth <= 8 {
        png::BitDepth::Eight
    } else {
        png::BitDepth::Sixteen
    });
    enc.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let mut writer = enc
        .write_header()
        .map_err(|e| png_err("write the PNG header", path, e))?;
    if img.depth <= 8 {
        let bytes: Vec<u8> = img.px.iter().map(|v| *v as u8).collect();
        writer
            .write_image_data(&bytes)
            .map_err(|e| png_err("write PNG pixels", path, e))?;
    } else {
        let mut bytes = Vec::with_capacity(img.px.len() * 2);
        for v in &img.px {
            bytes.extend_from_slice(&v.to_be_bytes());
        }
        writer
            .write_image_data(&bytes)
            .map_err(|e| png_err("write PNG pixels", path, e))?;
    }
    writer
        .finish()
        .map_err(|e| png_err("finish the PNG", path, e))?;
    Ok(())
}

/// Decode a PNG to RGBA8, returning `(width, height, samples)`.
///
/// Used for exactly one thing: reading back the false-colour distance map that
/// `butteraugli_main --distmap` writes, so the app can show **Butteraugli's own** heat map
/// rather than a re-colouring of it. 16-bit input is reduced to 8 bits (the display buffer
/// is 8-bit) and palette/gray input is expanded, both by the `png` crate's transforms.
pub fn read_rgba8(bytes: &[u8]) -> DoResult<(u32, u32, Vec<u8>)> {
    let bad = |why: String| DoError::new(ErrorCode::MalformedInput, why);
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(
        png::Transformations::normalize_to_color8() | png::Transformations::EXPAND,
    );
    let mut reader = dec.read_info().map_err(|e| {
        bad(format!(
            "a PNG written by a measurement tool has no readable header: {e}"
        ))
    })?;
    let mut buf = vec![0u8; reader.output_buffer_size().unwrap_or(0)];
    let info = reader.next_frame(&mut buf).map_err(|e| {
        bad(format!(
            "a PNG written by a measurement tool could not be decoded: {e}"
        ))
    })?;
    let (w, h) = (info.width, info.height);
    let px = (w as usize).checked_mul(h as usize).ok_or_else(|| {
        bad("a PNG written by a measurement tool has impossible dimensions".into())
    })?;
    let src = &buf[..info.buffer_size()];
    let channels = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => {
            return Err(bad(
                "a PNG written by a measurement tool is still palettised after expansion".into(),
            ))
        }
    };
    if src.len() < px * channels {
        return Err(bad(format!(
            "a PNG written by a measurement tool is short: {} bytes for {w}x{h}x{channels}",
            src.len()
        )));
    }
    let mut out = Vec::with_capacity(px * 4);
    for p in src[..px * channels].chunks_exact(channels) {
        let (r, g, b, a) = match channels {
            1 => (p[0], p[0], p[0], 255),
            2 => (p[0], p[0], p[0], p[1]),
            3 => (p[0], p[1], p[2], 255),
            _ => (p[0], p[1], p[2], p[3]),
        };
        out.extend_from_slice(&[r, g, b, a]);
    }
    Ok((w, h, out))
}

fn png_err(what: &str, path: &Path, e: png::EncodingError) -> DoError {
    DoError::new(
        ErrorCode::Io,
        format!("could not {what} for {}", path.display()),
    )
    .with_detail(e.to_string())
}

/// A single-channel float image read from a PFM file.
#[derive(Debug, Clone, PartialEq)]
pub struct FloatMap {
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
    /// `width * height` values in top-to-bottom row order.
    pub values: Vec<f32>,
}

impl FloatMap {
    /// Smallest and largest value, or `(0.0, 0.0)` for an empty map.
    pub fn range(&self) -> (f64, f64) {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for v in &self.values {
            let v = f64::from(*v);
            if v.is_finite() {
                lo = lo.min(v);
                hi = hi.max(v);
            }
        }
        if lo.is_finite() && hi.is_finite() {
            (lo, hi)
        } else {
            (0.0, 0.0)
        }
    }
}

/// Parse a grayscale PFM file (`Pf`), as written by `butteraugli_main --rawdistmap`.
///
/// PFM stores rows **bottom-to-top**; they are flipped here so row 0 is the top of the
/// image, matching every other buffer in this crate.
pub fn read_pfm_gray(bytes: &[u8]) -> DoResult<FloatMap> {
    let bad = |why: &str| {
        DoError::new(
            ErrorCode::MalformedInput,
            "the distance map written by butteraugli_main could not be read",
        )
        .with_detail(why.to_string())
    };
    // Four whitespace-separated header tokens ("Pf", width, height, scale), then exactly
    // one whitespace byte, then the binary body.
    let mut pos = 0usize;
    let mut tokens: Vec<String> = Vec::with_capacity(4);
    while tokens.len() < 4 {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let start = pos;
        while pos < bytes.len() && !bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if start == pos {
            return Err(bad("truncated PFM header"));
        }
        tokens.push(String::from_utf8_lossy(&bytes[start..pos]).into_owned());
    }
    pos += 1; // the single whitespace byte that terminates the header

    if tokens[0] != "Pf" {
        return Err(bad(&format!(
            "expected a grayscale PFM ('Pf'), found '{}'",
            tokens[0]
        )));
    }
    let width: u32 = tokens[1].parse().map_err(|_| bad("bad PFM width"))?;
    let height: u32 = tokens[2].parse().map_err(|_| bad("bad PFM height"))?;
    let scale: f32 = tokens[3].parse().map_err(|_| bad("bad PFM scale"))?;
    // A negative scale means little-endian samples, which is what libjxl writes on x86.
    let little_endian = scale < 0.0;

    let count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| bad("PFM dimensions overflow"))?;
    let need = count
        .checked_mul(4)
        .ok_or_else(|| bad("PFM dimensions overflow"))?;
    if bytes.len() < pos + need {
        return Err(bad(&format!(
            "PFM body is {} bytes, {need} needed for {width}x{height}",
            bytes.len().saturating_sub(pos)
        )));
    }
    let body = &bytes[pos..pos + need];
    let mut rows: Vec<f32> = Vec::with_capacity(count);
    for c in body.chunks_exact(4) {
        let a = [c[0], c[1], c[2], c[3]];
        rows.push(if little_endian {
            f32::from_le_bytes(a)
        } else {
            f32::from_be_bytes(a)
        });
    }
    // Flip bottom-to-top into top-to-bottom.
    let mut values = vec![0f32; count];
    let w = width as usize;
    for y in 0..height as usize {
        let src = (height as usize - 1 - y) * w;
        values[y * w..y * w + w].copy_from_slice(&rows[src..src + w]);
    }
    Ok(FloatMap {
        width,
        height,
        values,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pfm_round_trip_flips_rows() {
        // 2x2, little-endian, rows stored bottom-to-top: [3,4] then [1,2].
        let mut b = b"Pf\n2 2\n-1.0\n".to_vec();
        for v in [3f32, 4.0, 1.0, 2.0] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        let m = read_pfm_gray(&b).unwrap();
        assert_eq!(m.width, 2);
        assert_eq!(m.height, 2);
        assert_eq!(m.values, vec![1.0, 2.0, 3.0, 4.0]);
        assert_eq!(m.range(), (1.0, 4.0));
    }

    #[test]
    fn pfm_rejects_colour_and_truncation() {
        assert!(read_pfm_gray(b"PF\n2 2\n-1.0\n").is_err());
        let mut b = b"Pf\n2 2\n-1.0\n".to_vec();
        b.extend_from_slice(&[0u8; 4]);
        assert!(read_pfm_gray(&b).is_err());
    }

    #[test]
    fn writes_readable_8_and_16_bit_png() {
        let dir = tempfile::tempdir().unwrap();
        for (depth, expect) in [(8u8, png::BitDepth::Eight), (16, png::BitDepth::Sixteen)] {
            let img = Rgb {
                width: 2,
                height: 1,
                depth,
                px: vec![1, 2, 3, 4, 5, 6],
            };
            let p = dir.path().join(format!("x{depth}.png"));
            write_rgb(&p, &img).unwrap();
            let dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&p).unwrap()));
            let reader = dec.read_info().unwrap();
            let info = reader.info();
            assert_eq!(info.bit_depth, expect);
            assert_eq!(info.color_type, png::ColorType::Rgb);
            assert!(info.srgb.is_some(), "the sRGB chunk must be present");
        }
    }
}
