//! Loading, cropping and compositing the display buffers a metrics request compares.
//!
//! Everything downstream of this module works on **one representation**: RGBA samples held
//! in `u16`, with an explicit bit depth of 8 or 16 that says what the full-scale value is.
//! An 8-bit buffer is *not* rescaled to 16 bits on load — its samples stay 0..=255 and
//! `depth` stays 8 — because rescaling would silently invent precision and would change
//! the PSNR peak.

use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::geometry::CropRect;
use do_types::metrics::CompositeBackground;
use do_types::preview::{PixelBufferDesc, SampleFormat};
use std::path::{Component, Path};

/// An RGBA image at 8- or 16-bit precision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rgba {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// 8 or 16.
    pub depth: u8,
    /// `width * height * 4` samples, row-major, R,G,B,A.
    pub px: Vec<u16>,
}

/// An opaque RGB image at 8- or 16-bit precision (alpha already composited).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rgb {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// 8 or 16.
    pub depth: u8,
    /// `width * height * 3` samples, row-major, R,G,B.
    pub px: Vec<u16>,
}

impl Rgba {
    /// Full-scale sample value (255 or 65535).
    pub fn max_value(&self) -> u16 {
        max_for_depth(self.depth)
    }

    /// True when every alpha sample is full scale.
    pub fn is_opaque(&self) -> bool {
        let m = self.max_value();
        self.px.chunks_exact(4).all(|p| p[3] == m)
    }

    /// Extract a sub-rectangle. The rectangle must lie inside the image.
    pub fn crop(&self, rect: CropRect) -> DoResult<Rgba> {
        let x1 = rect.x.checked_add(rect.width);
        let y1 = rect.y.checked_add(rect.height);
        if rect.width == 0
            || rect.height == 0
            || x1.is_none_or(|v| v > self.width)
            || y1.is_none_or(|v| v > self.height)
        {
            return Err(DoError::new(
                ErrorCode::ParameterOutOfRange,
                "the analysis rectangle is not inside the image",
            )
            .with_detail(format!(
                "rect {},{} {}x{} against a {}x{} buffer",
                rect.x, rect.y, rect.width, rect.height, self.width, self.height
            )));
        }
        let mut px = Vec::with_capacity(rect.width as usize * rect.height as usize * 4);
        for y in rect.y..rect.y + rect.height {
            let row = (y as usize) * (self.width as usize) * 4;
            let a = row + (rect.x as usize) * 4;
            let b = a + (rect.width as usize) * 4;
            px.extend_from_slice(&self.px[a..b]);
        }
        Ok(Rgba {
            width: rect.width,
            height: rect.height,
            depth: self.depth,
            px,
        })
    }

    /// Composite over an opaque background, producing RGB at the same depth.
    ///
    /// `out = round(fg * a + bg * (1 - a))` with `a` in 0..=1. The samples are treated as
    /// **non-premultiplied**; a premultiplied descriptor is rejected at load time because
    /// un-premultiplying is lossy and would change the numbers.
    pub fn composite(&self, bg: CompositeBackground) -> Rgb {
        let m = f64::from(self.max_value());
        let bg8 = match bg {
            CompositeBackground::Black => [0u8, 0, 0],
            CompositeBackground::White => [255u8, 255, 255],
            CompositeBackground::Custom { rgb } => rgb,
        };
        // The background is stated in sRGB 8-bit; scale it to this buffer's full scale.
        let bgv: [f64; 3] = [
            f64::from(bg8[0]) / 255.0 * m,
            f64::from(bg8[1]) / 255.0 * m,
            f64::from(bg8[2]) / 255.0 * m,
        ];
        let mut px = Vec::with_capacity(self.px.len() / 4 * 3);
        for p in self.px.chunks_exact(4) {
            let a = f64::from(p[3]) / m;
            for c in 0..3 {
                let v = f64::from(p[c]) * a + bgv[c] * (1.0 - a);
                px.push(v.round().clamp(0.0, m) as u16);
            }
        }
        Rgb {
            width: self.width,
            height: self.height,
            depth: self.depth,
            px,
        }
    }

    /// The alpha plane as a single-channel image at this depth.
    pub fn alpha_plane(&self) -> Vec<u16> {
        self.px.chunks_exact(4).map(|p| p[3]).collect()
    }
}

impl Rgb {
    /// Full-scale sample value (255 or 65535).
    pub fn max_value(&self) -> u16 {
        max_for_depth(self.depth)
    }
}

fn max_for_depth(depth: u8) -> u16 {
    if depth <= 8 {
        255
    } else {
        u16::MAX
    }
}

/// Reject anything that is not a plain relative path inside the scratch directory.
///
/// The handles come across the IPC boundary; a `..` component or an absolute path would
/// read a file the app never authorised.
pub fn resolve_handle(scratch: &Path, handle: &str) -> DoResult<std::path::PathBuf> {
    if handle.is_empty() {
        return Err(DoError::new(
            ErrorCode::ProtocolError,
            "a pixel buffer handle was empty",
        ));
    }
    let rel = Path::new(handle);
    let bad = rel.components().any(|c| !matches!(c, Component::Normal(_)));
    if bad || rel.is_absolute() {
        return Err(DoError::new(
            ErrorCode::Unauthorized,
            "a pixel buffer handle is not a plain relative path inside the scratch directory",
        )
        .with_detail(handle.to_string()));
    }
    Ok(scratch.join(rel))
}

/// Load the raw buffer a [`PixelBufferDesc`] describes and expand it to RGBA.
///
/// Accepts 1, 2, 3 or 4 channels at [`SampleFormat::U8`] or [`SampleFormat::U16`].
/// [`SampleFormat::F32`] is refused: a float buffer carries no stated range here, and
/// guessing one would produce a metric value that means nothing.
pub fn load(scratch: &Path, desc: &PixelBufferDesc) -> DoResult<Rgba> {
    let path = resolve_handle(scratch, &desc.handle)?;
    let bytes = std::fs::read(&path).map_err(|e| {
        DoError::new(
            ErrorCode::Io,
            format!("could not read the pixel buffer {}: {e}", path.display()),
        )
        .with_detail(desc.handle.clone())
    })?;
    from_bytes(&bytes, desc)
}

/// Expand an already-read raw buffer to RGBA.
pub fn from_bytes(bytes: &[u8], desc: &PixelBufferDesc) -> DoResult<Rgba> {
    if desc.width == 0 || desc.height == 0 {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            "a pixel buffer has a zero dimension",
        ));
    }
    if desc.premultiplied {
        return Err(DoError::new(
            ErrorCode::UnsupportedVariant,
            "metrics need non-premultiplied samples",
        )
        .with_detail(format!(
            "buffer '{}' is marked premultiplied; un-premultiplying is lossy and would \
             change the score",
            desc.handle
        ))
        .with_suggestion("Hand metrics the un-premultiplied display buffer"));
    }
    let (depth, sample_bytes) = match desc.format {
        SampleFormat::U8 => (8u8, 1usize),
        SampleFormat::U16 => (16u8, 2usize),
        SampleFormat::F32 => {
            return Err(DoError::new(
                ErrorCode::UnsupportedVariant,
                "metrics cannot score a floating-point buffer without a stated range",
            )
            .with_detail(format!("buffer '{}' is f32", desc.handle))
            .with_suggestion(
                "Supply the display-referred sRGB 8-bit buffer produced by the display \
                 pipeline",
            ));
        }
    };
    let channels = desc.channels as usize;
    if !(1..=4).contains(&channels) {
        return Err(DoError::new(
            ErrorCode::UnsupportedVariant,
            format!("a pixel buffer has {channels} channels; 1..4 are supported"),
        ));
    }
    let row_bytes = (desc.width as usize)
        .checked_mul(channels)
        .and_then(|v| v.checked_mul(sample_bytes))
        .ok_or_else(|| DoError::new(ErrorCode::LimitExceeded, "pixel buffer row overflows"))?;
    let stride = if desc.stride == 0 {
        row_bytes
    } else {
        desc.stride as usize
    };
    if stride < row_bytes {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            "a pixel buffer stride is smaller than one row",
        )
        .with_detail(format!("stride {stride} < row {row_bytes}")));
    }
    let need = stride
        .checked_mul(desc.height as usize)
        .ok_or_else(|| DoError::new(ErrorCode::LimitExceeded, "pixel buffer overflows"))?;
    // The last row only needs `row_bytes`, so a buffer written without trailing padding on
    // the final row is still valid.
    let minimum = need - (stride - row_bytes);
    if bytes.len() < minimum {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            "a pixel buffer file is shorter than its descriptor",
        )
        .with_detail(format!(
            "buffer '{}': {} bytes on disk, {minimum} needed for {}x{}x{} at {} bits",
            desc.handle,
            bytes.len(),
            desc.width,
            desc.height,
            channels,
            depth
        )));
    }

    let max = max_for_depth(depth);
    let mut px = vec![0u16; desc.width as usize * desc.height as usize * 4];
    for y in 0..desc.height as usize {
        let src = y * stride;
        let dst = y * desc.width as usize * 4;
        for x in 0..desc.width as usize {
            let s = src + x * channels * sample_bytes;
            let mut ch = [0u16; 4];
            for (c, slot) in ch.iter_mut().enumerate().take(channels) {
                let o = s + c * sample_bytes;
                *slot = if sample_bytes == 1 {
                    u16::from(bytes[o])
                } else {
                    u16::from_le_bytes([bytes[o], bytes[o + 1]])
                };
            }
            let d = dst + x * 4;
            let (r, g, b, a) = match channels {
                1 => (ch[0], ch[0], ch[0], max),
                2 => (ch[0], ch[0], ch[0], ch[1]),
                3 => (ch[0], ch[1], ch[2], max),
                _ => (ch[0], ch[1], ch[2], ch[3]),
            };
            px[d] = r;
            px[d + 1] = g;
            px[d + 2] = b;
            px[d + 3] = a;
        }
    }
    Ok(Rgba {
        width: desc.width,
        height: desc.height,
        depth,
        px,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desc(handle: &str, w: u32, h: u32, ch: u8, f: SampleFormat) -> PixelBufferDesc {
        PixelBufferDesc {
            handle: handle.to_string(),
            width: w,
            height: h,
            channels: ch,
            format: f,
            stride: 0,
            premultiplied: false,
            interpretation: "srgb8-display".into(),
        }
    }

    #[test]
    fn expands_gray_to_rgba() {
        let d = desc("g", 2, 1, 1, SampleFormat::U8);
        let img = from_bytes(&[10, 200], &d).unwrap();
        assert_eq!(img.px, vec![10, 10, 10, 255, 200, 200, 200, 255]);
        assert!(img.is_opaque());
    }

    #[test]
    fn reads_u16_little_endian() {
        let d = desc("g", 1, 1, 3, SampleFormat::U16);
        let bytes = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06];
        let img = from_bytes(&bytes, &d).unwrap();
        assert_eq!(img.px, vec![0x0201, 0x0403, 0x0605, 65535]);
        assert_eq!(img.depth, 16);
    }

    #[test]
    fn honours_stride_padding() {
        let mut d = desc("g", 2, 2, 1, SampleFormat::U8);
        d.stride = 4;
        let bytes = [1u8, 2, 0, 0, 3, 4];
        let img = from_bytes(&bytes, &d).unwrap();
        assert_eq!(img.px[0], 1);
        assert_eq!(img.px[4], 2);
        assert_eq!(img.px[8], 3);
        assert_eq!(img.px[12], 4);
    }

    #[test]
    fn rejects_short_buffer() {
        let d = desc("g", 4, 4, 4, SampleFormat::U8);
        let e = from_bytes(&[0u8; 10], &d).unwrap_err();
        assert_eq!(e.code, ErrorCode::MalformedInput);
    }

    #[test]
    fn rejects_float_and_premultiplied() {
        let d = desc("g", 1, 1, 4, SampleFormat::F32);
        assert_eq!(
            from_bytes(&[0u8; 16], &d).unwrap_err().code,
            ErrorCode::UnsupportedVariant
        );
        let mut d = desc("g", 1, 1, 4, SampleFormat::U8);
        d.premultiplied = true;
        assert_eq!(
            from_bytes(&[0u8; 4], &d).unwrap_err().code,
            ErrorCode::UnsupportedVariant
        );
    }

    #[test]
    fn composites_half_alpha_over_white() {
        let d = desc("g", 1, 1, 4, SampleFormat::U8);
        let img = from_bytes(&[0, 0, 0, 128], &d).unwrap();
        let rgb = img.composite(CompositeBackground::White);
        // 0 * (128/255) + 255 * (1 - 128/255) = 127.0
        assert_eq!(rgb.px, vec![127, 127, 127]);
        let rgb = img.composite(CompositeBackground::Black);
        assert_eq!(rgb.px, vec![0, 0, 0]);
    }

    #[test]
    fn crop_rejects_out_of_bounds() {
        let d = desc("g", 4, 4, 1, SampleFormat::U8);
        let img = from_bytes(&[7u8; 16], &d).unwrap();
        assert!(img
            .crop(CropRect {
                x: 2,
                y: 2,
                width: 3,
                height: 1
            })
            .is_err());
        let c = img
            .crop(CropRect {
                x: 1,
                y: 1,
                width: 2,
                height: 2,
            })
            .unwrap();
        assert_eq!((c.width, c.height), (2, 2));
        assert_eq!(c.px.len(), 16);
    }

    #[test]
    fn handle_traversal_is_rejected() {
        let s = Path::new("C:/scratch");
        assert!(resolve_handle(s, "../secret").is_err());
        assert!(resolve_handle(s, "/etc/passwd").is_err());
        #[cfg(windows)]
        assert!(resolve_handle(s, "C:/windows/system32").is_err());
        assert!(resolve_handle(s, "preview.1.abc.output.rgba").is_ok());
    }
}
