//! Sample-buffer helpers shared by adapters.
//!
//! Everything here is an **explicit** conversion. Nothing in this module silently drops
//! precision, flattens alpha, or reinterprets a colour model; each function names what it
//! does and the callers record it in their notes.

use do_raster::{ColorInfo, Raster, RasterSequence, Samples};
use do_types::capability::{PixelModel, SamplePrecision};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::inspect::AlphaMode;

/// Pixel model implied by a channel count for a non-CMYK, non-indexed buffer.
pub fn model_for_channels(channels: u8) -> DoResult<PixelModel> {
    Ok(match channels {
        1 => PixelModel::Gray,
        2 => PixelModel::GrayAlpha,
        3 => PixelModel::Rgb,
        4 => PixelModel::Rgba,
        n => {
            return Err(DoError::new(
                ErrorCode::UnsupportedVariant,
                format!("{n}-channel buffers are not representable"),
            ))
        }
    })
}

/// Alpha presence implied by a model.
pub fn model_has_alpha(m: PixelModel) -> bool {
    matches!(m, PixelModel::GrayAlpha | PixelModel::Rgba)
}

/// Channel count for a model (CMYK = 4, indexed = 1 index sample).
pub fn channels_for_model(m: PixelModel) -> u8 {
    match m {
        PixelModel::Gray | PixelModel::Indexed => 1,
        PixelModel::GrayAlpha => 2,
        PixelModel::Rgb | PixelModel::Ycbcr => 3,
        PixelModel::Rgba | PixelModel::Cmyk => 4,
    }
}

/// Precision tag for a storage width. Sources with a narrower nominal precision
/// (10/12-bit stored in `u16`, 1/2/4-bit stored in `u8`) keep their own tag; this is only
/// the fallback when the container says nothing more specific.
pub fn precision_for_bits(bits: u8) -> SamplePrecision {
    match bits {
        1 => SamplePrecision::Int1,
        2 => SamplePrecision::Int2,
        4 => SamplePrecision::Int4,
        8 => SamplePrecision::Int8,
        10 => SamplePrecision::Int10,
        12 => SamplePrecision::Int12,
        16 => SamplePrecision::Int16,
        32 => SamplePrecision::Int32,
        _ => SamplePrecision::Int8,
    }
}

/// Bits actually stored per sample for a precision tag.
pub fn storage_bits(p: SamplePrecision) -> u8 {
    match p {
        SamplePrecision::Int1
        | SamplePrecision::Int2
        | SamplePrecision::Int4
        | SamplePrecision::Int8 => 8,
        SamplePrecision::Int10 | SamplePrecision::Int12 | SamplePrecision::Int16 => 16,
        SamplePrecision::Float16 => 16,
        SamplePrecision::Int32 | SamplePrecision::Float32 => 32,
    }
}

/// Convert a big-endian `u16` byte stream (PNG, TIFF motorola, `avifdec` PNG output) to
/// native `u16` samples.
pub fn u16_from_be_bytes(bytes: &[u8]) -> DoResult<Vec<u16>> {
    if !bytes.len().is_multiple_of(2) {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            "16-bit sample stream has an odd byte length",
        ));
    }
    Ok(bytes
        .chunks_exact(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect())
}

/// Convert native `u16` samples to a big-endian byte stream (what the `png` crate writes).
pub fn u16_to_be_bytes(samples: &[u16]) -> Vec<u8> {
    let mut v = Vec::with_capacity(samples.len() * 2);
    for s in samples {
        v.extend_from_slice(&s.to_be_bytes());
    }
    v
}

/// Convert a native-endian `u16` byte stream (libvips `ushort` memory) to `u16` samples.
pub fn u16_from_ne_bytes(bytes: &[u8]) -> DoResult<Vec<u16>> {
    if !bytes.len().is_multiple_of(2) {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            "16-bit sample stream has an odd byte length",
        ));
    }
    Ok(bytes
        .chunks_exact(2)
        .map(|c| u16::from_ne_bytes([c[0], c[1]]))
        .collect())
}

/// Convert a native-endian `f32` byte stream to `f32` samples.
pub fn f32_from_ne_bytes(bytes: &[u8]) -> DoResult<Vec<f32>> {
    if !bytes.len().is_multiple_of(4) {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            "float sample stream length is not a multiple of 4",
        ));
    }
    Ok(bytes
        .chunks_exact(4)
        .map(|c| f32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
        .collect())
}

/// Expand sub-byte packed rows (1/2/4-bit gray or indexed) to one byte per sample,
/// **without** scaling the values — an index stays an index, a 4-bit gray level stays
/// 0–15. Callers that want display values scale explicitly.
pub fn unpack_subbyte_rows(
    packed: &[u8],
    width: u32,
    height: u32,
    bit_depth: u8,
) -> DoResult<Vec<u8>> {
    if !matches!(bit_depth, 1 | 2 | 4) {
        return Err(DoError::internal(format!(
            "unpack_subbyte_rows called with bit depth {bit_depth}"
        )));
    }
    let per_byte = 8 / bit_depth as usize;
    let mask = (1u16 << bit_depth) as u8 - 1;
    let row_bytes = (width as usize * bit_depth as usize).div_ceil(8);
    if packed.len() < row_bytes * height as usize {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            format!(
                "packed {bit_depth}-bit image is {} bytes, {} expected",
                packed.len(),
                row_bytes * height as usize
            ),
        ));
    }
    let mut out = Vec::with_capacity(width as usize * height as usize);
    for y in 0..height as usize {
        let row = &packed[y * row_bytes..(y + 1) * row_bytes];
        for x in 0..width as usize {
            let byte = row[x / per_byte];
            let shift = 8 - bit_depth as usize * (x % per_byte + 1);
            out.push((byte >> shift) & mask);
        }
    }
    Ok(out)
}

/// Scale sub-byte values so the full range maps onto 0–255 (PNG's `EXPAND` semantics for
/// grayscale: 1-bit 0/1 → 0/255, 4-bit 0..15 → 0..255).
pub fn scale_subbyte_gray(values: &mut [u8], bit_depth: u8) {
    let max = ((1u16 << bit_depth) - 1) as u32;
    if max == 0 {
        return;
    }
    for v in values.iter_mut() {
        *v = ((*v as u32 * 255 + max / 2) / max) as u8;
    }
}

/// Expand an indexed image to RGB or RGBA at 8 bits, given the PLTE/tRNS bytes.
///
/// `palette` is 3 bytes per entry; `trns` (if present) is one alpha byte per entry, with
/// missing entries treated as opaque, exactly as the PNG spec defines.
pub fn expand_palette(
    indices: &[u8],
    palette: &[u8],
    trns: Option<&[u8]>,
) -> DoResult<(Vec<u8>, u8)> {
    let entries = palette.len() / 3;
    if entries == 0 {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            "indexed image has an empty palette",
        ));
    }
    let has_alpha = trns.is_some();
    let ch = if has_alpha { 4usize } else { 3 };
    let mut out = Vec::with_capacity(indices.len() * ch);
    for &i in indices {
        let e = i as usize;
        if e >= entries {
            return Err(DoError::new(
                ErrorCode::MalformedInput,
                format!("palette index {e} is outside the {entries}-entry palette"),
            ));
        }
        out.push(palette[e * 3]);
        out.push(palette[e * 3 + 1]);
        out.push(palette[e * 3 + 2]);
        if let Some(t) = trns {
            out.push(t.get(e).copied().unwrap_or(255));
        }
    }
    Ok((out, ch as u8))
}

/// Undo Adobe's inversion of CMYK/YCCK JPEG samples (Photoshop writes 255-x ink values).
pub fn invert_samples_u8(samples: &mut [u8]) {
    for s in samples.iter_mut() {
        *s = 255 - *s;
    }
}

/// Add an opaque alpha channel — an explicit representation change, never implicit.
pub fn add_opaque_alpha(r: &Raster) -> DoResult<Raster> {
    if r.has_alpha() {
        return Ok(r.clone());
    }
    let n = r.width as usize * r.height as usize;
    let ch = r.channels as usize;
    let samples = match &r.samples {
        Samples::U8(v) => {
            let mut o = Vec::with_capacity(n * (ch + 1));
            for p in v.chunks_exact(ch) {
                o.extend_from_slice(p);
                o.push(u8::MAX);
            }
            Samples::U8(o)
        }
        Samples::U16(v) => {
            let mut o = Vec::with_capacity(n * (ch + 1));
            for p in v.chunks_exact(ch) {
                o.extend_from_slice(p);
                o.push(u16::MAX);
            }
            Samples::U16(o)
        }
        Samples::F32(v) => {
            let mut o = Vec::with_capacity(n * (ch + 1));
            for p in v.chunks_exact(ch) {
                o.extend_from_slice(p);
                o.push(1.0);
            }
            Samples::F32(o)
        }
    };
    let model = match r.model {
        PixelModel::Gray => PixelModel::GrayAlpha,
        PixelModel::Rgb | PixelModel::Ycbcr => PixelModel::Rgba,
        other => {
            return Err(DoError::new(
                ErrorCode::UnsupportedVariant,
                format!("cannot add an alpha channel to a {other:?} buffer"),
            ))
        }
    };
    Raster::new(
        r.width,
        r.height,
        r.channels + 1,
        model,
        AlphaMode::Straight,
        r.source_precision,
        samples,
        r.color.clone(),
    )
}

/// Drop the alpha channel. This **loses information** and callers must record it as an
/// alpha-flattening change; it never composites onto a background.
pub fn drop_alpha(r: &Raster) -> DoResult<Raster> {
    if !r.has_alpha() {
        return Ok(r.clone());
    }
    let ch = r.channels as usize;
    let keep = ch - 1;
    let samples = match &r.samples {
        Samples::U8(v) => Samples::U8(
            v.chunks_exact(ch)
                .flat_map(|p| p[..keep].to_vec())
                .collect(),
        ),
        Samples::U16(v) => Samples::U16(
            v.chunks_exact(ch)
                .flat_map(|p| p[..keep].to_vec())
                .collect(),
        ),
        Samples::F32(v) => Samples::F32(
            v.chunks_exact(ch)
                .flat_map(|p| p[..keep].to_vec())
                .collect(),
        ),
    };
    let model = match r.model {
        PixelModel::GrayAlpha => PixelModel::Gray,
        PixelModel::Rgba => PixelModel::Rgb,
        other => {
            return Err(DoError::new(
                ErrorCode::UnsupportedVariant,
                format!("cannot drop alpha from a {other:?} buffer"),
            ))
        }
    };
    Raster::new(
        r.width,
        r.height,
        keep as u8,
        model,
        AlphaMode::None,
        r.source_precision,
        samples,
        r.color.clone(),
    )
}

/// Convert gray/gray+alpha to RGB/RGBA by channel replication (exact, reversible).
pub fn gray_to_rgb(r: &Raster) -> DoResult<Raster> {
    let (model, out_ch) = match r.model {
        PixelModel::Gray => (PixelModel::Rgb, 3usize),
        PixelModel::GrayAlpha => (PixelModel::Rgba, 4usize),
        _ => return Ok(r.clone()),
    };
    let in_ch = r.channels as usize;
    macro_rules! expand {
        ($v:expr) => {{
            let mut o = Vec::with_capacity(r.width as usize * r.height as usize * out_ch);
            for p in $v.chunks_exact(in_ch) {
                o.push(p[0]);
                o.push(p[0]);
                o.push(p[0]);
                if in_ch == 2 {
                    o.push(p[1]);
                }
            }
            o
        }};
    }
    let samples = match &r.samples {
        Samples::U8(v) => Samples::U8(expand!(v)),
        Samples::U16(v) => Samples::U16(expand!(v)),
        Samples::F32(v) => Samples::F32(expand!(v)),
    };
    Raster::new(
        r.width,
        r.height,
        out_ch as u8,
        model,
        r.alpha,
        r.source_precision,
        samples,
        r.color.clone(),
    )
}

/// Interleaved RGBA8 view for engines that only accept 8-bit RGBA (imagequant, GIF
/// palettes, `ico`). Precision reduction from 16-bit/float is explicit and reported by the
/// caller.
pub fn to_rgba8(r: &Raster) -> DoResult<Vec<u8>> {
    let rgb = gray_to_rgb(r)?;
    let with_a = add_opaque_alpha(&rgb)?;
    let q = with_a.quantize_u8();
    match q.samples {
        Samples::U8(v) => Ok(v),
        _ => Err(DoError::internal("quantize_u8 did not produce U8 samples")),
    }
}

/// Un-premultiply straight from associated alpha, at the buffer's own precision.
///
/// Values where alpha is zero become zero (there is nothing to recover); the caller must
/// have recorded that the source declared premultiplied alpha, so hidden RGB was already
/// destroyed by the producer.
pub fn unpremultiply(r: &Raster) -> DoResult<Raster> {
    if r.alpha != AlphaMode::Premultiplied {
        return Ok(r.clone());
    }
    let ch = r.channels as usize;
    let ai = ch - 1;
    let samples = match &r.samples {
        Samples::U8(v) => {
            let mut o = v.clone();
            for p in o.chunks_exact_mut(ch) {
                let a = p[ai] as u32;
                if a == 0 {
                    p[..ai].fill(0);
                } else if a < 255 {
                    for c in p[..ai].iter_mut() {
                        *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
                    }
                }
            }
            Samples::U8(o)
        }
        Samples::U16(v) => {
            let mut o = v.clone();
            for p in o.chunks_exact_mut(ch) {
                let a = p[ai] as u32;
                if a == 0 {
                    p[..ai].fill(0);
                } else if a < 65535 {
                    for c in p[..ai].iter_mut() {
                        *c = ((*c as u32 * 65535 + a / 2) / a).min(65535) as u16;
                    }
                }
            }
            Samples::U16(o)
        }
        Samples::F32(v) => {
            let mut o = v.clone();
            for p in o.chunks_exact_mut(ch) {
                let a = p[ai];
                if a <= 0.0 {
                    p[..ai].fill(0.0);
                } else {
                    for c in p[..ai].iter_mut() {
                        *c /= a;
                    }
                }
            }
            Samples::F32(o)
        }
    };
    Raster::new(
        r.width,
        r.height,
        r.channels,
        r.model,
        AlphaMode::Straight,
        r.source_precision,
        samples,
        r.color.clone(),
    )
}

/// Premultiply alpha into the colour channels (destroys hidden RGB — the caller records it).
pub fn premultiply(r: &Raster) -> DoResult<Raster> {
    if !r.has_alpha() || r.alpha == AlphaMode::Premultiplied {
        return Ok(r.clone());
    }
    let ch = r.channels as usize;
    let ai = ch - 1;
    let samples = match &r.samples {
        Samples::U8(v) => {
            let mut o = v.clone();
            for p in o.chunks_exact_mut(ch) {
                let a = p[ai] as u32;
                for c in p[..ai].iter_mut() {
                    *c = ((*c as u32 * a + 127) / 255) as u8;
                }
            }
            Samples::U8(o)
        }
        Samples::U16(v) => {
            let mut o = v.clone();
            for p in o.chunks_exact_mut(ch) {
                let a = p[ai] as u32;
                for c in p[..ai].iter_mut() {
                    *c = ((*c as u32 * a + 32767) / 65535) as u16;
                }
            }
            Samples::U16(o)
        }
        Samples::F32(v) => {
            let mut o = v.clone();
            for p in o.chunks_exact_mut(ch) {
                let a = p[ai];
                for c in p[..ai].iter_mut() {
                    *c *= a;
                }
            }
            Samples::F32(o)
        }
    };
    Raster::new(
        r.width,
        r.height,
        r.channels,
        r.model,
        AlphaMode::Premultiplied,
        r.source_precision,
        samples,
        r.color.clone(),
    )
}

/// Composite a sub-rectangle frame onto a canvas, honouring the APNG/GIF/WebP blend and
/// disposal rules. Used by decoders that report full-canvas frames.
///
/// `blend` is `"source"` (replace, including alpha) or `"over"` (source-over). `dispose`
/// applies **after** the frame is presented: `"background"` clears the frame rectangle,
/// `"previous"` restores the canvas snapshot, `"none"` leaves it.
pub struct Compositor {
    width: u32,
    height: u32,
    channels: usize,
    canvas: Vec<u8>,
    previous: Vec<u8>,
}

impl Compositor {
    /// New transparent canvas with `channels` 8-bit channels.
    pub fn new(width: u32, height: u32, channels: usize) -> Self {
        let n = width as usize * height as usize * channels;
        Self {
            width,
            height,
            channels,
            canvas: vec![0u8; n],
            previous: vec![0u8; n],
        }
    }

    /// Current canvas samples.
    pub fn canvas(&self) -> &[u8] {
        &self.canvas
    }

    /// Draw a sub-rectangle and return the canvas after presentation.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        sub: &[u8],
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        blend_over: bool,
        dispose: &str,
    ) -> DoResult<Vec<u8>> {
        let ch = self.channels;
        if sub.len() != w as usize * h as usize * ch {
            return Err(DoError::new(
                ErrorCode::MalformedInput,
                format!(
                    "frame buffer is {} bytes, {} expected for {w}x{h}x{ch}",
                    sub.len(),
                    w as usize * h as usize * ch
                ),
            ));
        }
        if x.saturating_add(w) > self.width || y.saturating_add(h) > self.height {
            return Err(DoError::new(
                ErrorCode::MalformedInput,
                format!(
                    "frame rectangle {w}x{h}+{x}+{y} does not fit the {}x{} canvas",
                    self.width, self.height
                ),
            ));
        }
        if dispose == "previous" {
            self.previous.copy_from_slice(&self.canvas);
        }
        for row in 0..h as usize {
            let cy = y as usize + row;
            for col in 0..w as usize {
                let cx = x as usize + col;
                let d = (cy * self.width as usize + cx) * ch;
                let s = (row * w as usize + col) * ch;
                if blend_over && ch >= 2 {
                    let sa = sub[s + ch - 1] as u32;
                    if sa == 255 {
                        self.canvas[d..d + ch].copy_from_slice(&sub[s..s + ch]);
                    } else if sa > 0 {
                        let da = self.canvas[d + ch - 1] as u32;
                        // Source-over in straight alpha, 8-bit, rounded.
                        let oa = sa + da * (255 - sa) / 255;
                        for c in 0..ch - 1 {
                            let sc = sub[s + c] as u32;
                            let dc = self.canvas[d + c] as u32;
                            let num = sc * sa + dc * da * (255 - sa) / 255;
                            // `oa == 0` means both source and destination were fully
                            // transparent; there is no colour to carry, so 0 is the answer
                            // rather than a division by zero.
                            self.canvas[d + c] = match (num + oa / 2).checked_div(oa) {
                                Some(v) => v.min(255) as u8,
                                None => 0,
                            };
                        }
                        self.canvas[d + ch - 1] = oa.min(255) as u8;
                    }
                } else {
                    self.canvas[d..d + ch].copy_from_slice(&sub[s..s + ch]);
                }
            }
        }
        let presented = self.canvas.clone();
        match dispose {
            "background" => {
                for row in 0..h as usize {
                    let cy = y as usize + row;
                    let start = (cy * self.width as usize + x as usize) * ch;
                    let end = start + w as usize * ch;
                    self.canvas[start..end].fill(0);
                }
            }
            "previous" => self.canvas.copy_from_slice(&self.previous),
            _ => {}
        }
        Ok(presented)
    }
}

/// Wrap one raster as a single-frame sequence.
pub fn single(r: Raster) -> RasterSequence {
    let (w, h) = (r.width, r.height);
    RasterSequence {
        canvas_width: w,
        canvas_height: h,
        frames: vec![r],
        is_animation: false,
        loop_count: 0,
    }
}

/// Build a raster from 8-bit interleaved samples.
pub fn raster_u8(
    width: u32,
    height: u32,
    channels: u8,
    samples: Vec<u8>,
    color: ColorInfo,
) -> DoResult<Raster> {
    let model = model_for_channels(channels)?;
    Raster::new(
        width,
        height,
        channels,
        model,
        if model_has_alpha(model) {
            AlphaMode::Straight
        } else {
            AlphaMode::None
        },
        SamplePrecision::Int8,
        Samples::U8(samples),
        color,
    )
}

/// Build a raster from 16-bit interleaved samples with an explicit nominal precision.
pub fn raster_u16(
    width: u32,
    height: u32,
    channels: u8,
    samples: Vec<u16>,
    precision: SamplePrecision,
    color: ColorInfo,
) -> DoResult<Raster> {
    let model = model_for_channels(channels)?;
    Raster::new(
        width,
        height,
        channels,
        model,
        if model_has_alpha(model) {
            AlphaMode::Straight
        } else {
            AlphaMode::None
        },
        precision,
        Samples::U16(samples),
        color,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r8(w: u32, h: u32, ch: u8, data: Vec<u8>) -> Raster {
        raster_u8(w, h, ch, data, ColorInfo::default()).unwrap()
    }

    #[test]
    fn models_and_channels_round_trip() {
        for ch in 1..=4u8 {
            let m = model_for_channels(ch).unwrap();
            assert_eq!(channels_for_model(m), ch);
        }
        assert_eq!(
            model_for_channels(5).unwrap_err().code,
            ErrorCode::UnsupportedVariant
        );
        assert!(model_has_alpha(PixelModel::Rgba));
        assert!(!model_has_alpha(PixelModel::Rgb));
    }

    #[test]
    fn be_and_ne_u16_conversions() {
        assert_eq!(u16_from_be_bytes(&[0x12, 0x34]).unwrap(), vec![0x1234]);
        assert_eq!(u16_to_be_bytes(&[0x1234]), vec![0x12, 0x34]);
        assert_eq!(
            u16_from_ne_bytes(&0x1234u16.to_ne_bytes()).unwrap(),
            vec![0x1234]
        );
        assert_eq!(
            u16_from_be_bytes(&[1]).unwrap_err().code,
            ErrorCode::MalformedInput
        );
    }

    #[test]
    fn subbyte_unpack_preserves_indices_then_scales_separately() {
        // 4-bit, width 3 → 2 bytes per row: [0xAB, 0xC0]
        let out = unpack_subbyte_rows(&[0xAB, 0xC0], 3, 1, 4).unwrap();
        assert_eq!(out, vec![0xA, 0xB, 0xC]);
        let mut scaled = out.clone();
        scale_subbyte_gray(&mut scaled, 4);
        assert_eq!(scaled, vec![170, 187, 204]);

        // 1-bit, width 9 → 2 bytes per row
        let out = unpack_subbyte_rows(&[0b1010_0001, 0b1000_0000], 9, 1, 1).unwrap();
        assert_eq!(out, vec![1, 0, 1, 0, 0, 0, 0, 1, 1]);
        let mut scaled = out.clone();
        scale_subbyte_gray(&mut scaled, 1);
        assert_eq!(scaled, vec![255, 0, 255, 0, 0, 0, 0, 255, 255]);

        assert_eq!(
            unpack_subbyte_rows(&[0], 9, 1, 1).unwrap_err().code,
            ErrorCode::MalformedInput
        );
    }

    #[test]
    fn palette_expansion_with_and_without_trns() {
        let pal = [255, 0, 0, 0, 255, 0];
        let (rgb, ch) = expand_palette(&[0, 1, 1], &pal, None).unwrap();
        assert_eq!(ch, 3);
        assert_eq!(rgb, vec![255, 0, 0, 0, 255, 0, 0, 255, 0]);
        // tRNS shorter than the palette: missing entries are opaque
        let (rgba, ch) = expand_palette(&[0, 1], &pal, Some(&[7])).unwrap();
        assert_eq!(ch, 4);
        assert_eq!(rgba, vec![255, 0, 0, 7, 0, 255, 0, 255]);
        assert_eq!(
            expand_palette(&[9], &pal, None).unwrap_err().code,
            ErrorCode::MalformedInput
        );
    }

    #[test]
    fn alpha_add_and_drop_are_inverse_for_opaque_data() {
        let src = r8(2, 1, 3, vec![1, 2, 3, 4, 5, 6]);
        let with_a = add_opaque_alpha(&src).unwrap();
        assert_eq!(with_a.channels, 4);
        assert_eq!(with_a.model, PixelModel::Rgba);
        assert_eq!(
            with_a.samples,
            Samples::U8(vec![1, 2, 3, 255, 4, 5, 6, 255])
        );
        let back = drop_alpha(&with_a).unwrap();
        assert_eq!(back.samples, src.samples);
        assert_eq!(back.model, PixelModel::Rgb);
    }

    #[test]
    fn gray_to_rgb_replicates_and_keeps_alpha() {
        let g = r8(2, 1, 1, vec![10, 20]);
        let rgb = gray_to_rgb(&g).unwrap();
        assert_eq!(rgb.samples, Samples::U8(vec![10, 10, 10, 20, 20, 20]));
        let ga = r8(1, 1, 2, vec![30, 128]);
        let rgba = gray_to_rgb(&ga).unwrap();
        assert_eq!(rgba.samples, Samples::U8(vec![30, 30, 30, 128]));
        assert_eq!(rgba.model, PixelModel::Rgba);
    }

    #[test]
    fn premultiply_unpremultiply_zero_alpha_loses_hidden_rgb() {
        let mut src = r8(1, 1, 4, vec![200, 100, 50, 0]);
        src.alpha = AlphaMode::Straight;
        let pm = premultiply(&src).unwrap();
        assert_eq!(pm.samples, Samples::U8(vec![0, 0, 0, 0]));
        assert_eq!(pm.alpha, AlphaMode::Premultiplied);
        let back = unpremultiply(&pm).unwrap();
        assert_eq!(back.samples, Samples::U8(vec![0, 0, 0, 0]));
        assert_eq!(back.alpha, AlphaMode::Straight);
    }

    #[test]
    fn premultiply_round_trip_is_exact_for_full_alpha() {
        let src = r8(1, 1, 4, vec![200, 100, 50, 255]);
        let pm = premultiply(&src).unwrap();
        assert_eq!(pm.samples, Samples::U8(vec![200, 100, 50, 255]));
        assert_eq!(unpremultiply(&pm).unwrap().samples, src.samples);
    }

    #[test]
    fn to_rgba8_from_16_bit_gray_is_explicit_reduction() {
        let r = raster_u16(
            2,
            1,
            1,
            vec![0, 65535],
            SamplePrecision::Int16,
            ColorInfo::default(),
        )
        .unwrap();
        assert_eq!(
            to_rgba8(&r).unwrap(),
            vec![0, 0, 0, 255, 255, 255, 255, 255]
        );
    }

    #[test]
    fn compositor_source_replaces_and_over_blends() {
        let mut c = Compositor::new(2, 1, 4);
        // opaque red over transparent canvas, blend=source
        let f = c
            .draw(&[255, 0, 0, 255], 0, 0, 1, 1, false, "none")
            .unwrap();
        assert_eq!(&f[0..4], &[255, 0, 0, 255]);
        // half-transparent green over it, blend=over
        let f = c.draw(&[0, 255, 0, 128], 0, 0, 1, 1, true, "none").unwrap();
        assert_eq!(f[3], 255, "alpha stays opaque");
        assert!(f[1] > 100 && f[0] > 100, "blended, not replaced: {f:?}");
        // blend=source with transparency replaces, including alpha
        let f = c.draw(&[0, 0, 0, 0], 0, 0, 1, 1, false, "none").unwrap();
        assert_eq!(&f[0..4], &[0, 0, 0, 0]);
    }

    #[test]
    fn compositor_disposal_background_and_previous() {
        let mut c = Compositor::new(2, 1, 4);
        c.draw(&[9, 9, 9, 255], 0, 0, 1, 1, false, "none").unwrap();
        // dispose=background clears the drawn rect after presentation
        let f = c
            .draw(&[1, 2, 3, 255], 1, 0, 1, 1, false, "background")
            .unwrap();
        assert_eq!(&f[4..8], &[1, 2, 3, 255], "presented before disposal");
        assert_eq!(&c.canvas()[4..8], &[0, 0, 0, 0], "cleared after");
        assert_eq!(&c.canvas()[0..4], &[9, 9, 9, 255], "other pixels untouched");
        // dispose=previous restores the snapshot taken before the draw
        let f = c
            .draw(&[7, 7, 7, 255], 0, 0, 1, 1, false, "previous")
            .unwrap();
        assert_eq!(&f[0..4], &[7, 7, 7, 255]);
        assert_eq!(&c.canvas()[0..4], &[9, 9, 9, 255]);
    }

    #[test]
    fn compositor_rejects_out_of_canvas_rectangles() {
        let mut c = Compositor::new(2, 2, 4);
        assert_eq!(
            c.draw(&[0; 4], 2, 0, 1, 1, false, "none").unwrap_err().code,
            ErrorCode::MalformedInput
        );
        assert_eq!(
            c.draw(&[0; 8], 0, 0, 1, 1, false, "none").unwrap_err().code,
            ErrorCode::MalformedInput
        );
    }

    #[test]
    fn invert_undoes_adobe_cmyk_inversion() {
        let mut s = vec![0u8, 255, 10];
        invert_samples_u8(&mut s);
        assert_eq!(s, vec![255, 0, 245]);
    }
}
