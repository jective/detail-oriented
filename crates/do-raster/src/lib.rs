//! In-memory raster representation used between decoders, the pipeline and encoders.
//!
//! Design rules:
//! - Samples are kept at **source precision** (`U8`, `U16`, `F32`) — never silently
//!   converted to 8-bit. Conversions are explicit (`to_f32`, `quantize_u8`, …) and the
//!   pipeline records them in the change summary.
//! - Channel layout is interleaved, row-major, tightly packed (`stride == width * channels`).
//! - Colour interpretation travels with the buffer: ICC bytes, CICP, and the pixel model.
//! - Alpha association is explicit; encoders receive straight alpha unless they ask.
//! - A `Raster` is one frame/page. Multi-frame sources become `Vec<Frame>` with timing.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use do_types::capability::{PixelModel, SamplePrecision};
use do_types::color::Cicp;
use do_types::error::{DoError, ErrorCode};
use do_types::inspect::AlphaMode;
use do_types::preview::SampleFormat;

/// Sample storage.
#[derive(Debug, Clone, PartialEq)]
pub enum Samples {
    /// 8-bit unsigned.
    U8(Vec<u8>),
    /// 16-bit unsigned.
    U16(Vec<u16>),
    /// 32-bit float (nominal 0..1 for SDR; may exceed for HDR/linear).
    F32(Vec<f32>),
}

impl Samples {
    /// Sample format tag.
    pub fn format(&self) -> SampleFormat {
        match self {
            Samples::U8(_) => SampleFormat::U8,
            Samples::U16(_) => SampleFormat::U16,
            Samples::F32(_) => SampleFormat::F32,
        }
    }
    /// Number of samples.
    pub fn len(&self) -> usize {
        match self {
            Samples::U8(v) => v.len(),
            Samples::U16(v) => v.len(),
            Samples::F32(v) => v.len(),
        }
    }
    /// True if empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Bytes per sample.
    pub fn bytes_per_sample(&self) -> usize {
        match self {
            Samples::U8(_) => 1,
            Samples::U16(_) => 2,
            Samples::F32(_) => 4,
        }
    }
    /// Raw little-endian byte view (native endian on all supported targets).
    pub fn as_bytes(&self) -> &[u8] {
        match self {
            Samples::U8(v) => v,
            Samples::U16(v) => bytemuck::cast_slice(v),
            Samples::F32(v) => bytemuck::cast_slice(v),
        }
    }
    /// Sample `i` as f64 in native units (0..255, 0..65535, or float value).
    pub fn get_f64(&self, i: usize) -> f64 {
        match self {
            Samples::U8(v) => v[i] as f64,
            Samples::U16(v) => v[i] as f64,
            Samples::F32(v) => v[i] as f64,
        }
    }
}

/// Colour interpretation attached to a raster.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ColorInfo {
    /// Embedded ICC profile bytes (verbatim).
    pub icc: Option<Vec<u8>>,
    /// Non-ICC signaling.
    pub cicp: Option<Cicp>,
    /// True if samples are linear-light (e.g. after an explicit linearisation, or float EXR).
    pub linear: bool,
    /// Nominal white for float HDR buffers in nits, if known.
    pub hdr_peak_nits: Option<f32>,
}

/// One frame of animation / one page.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameTiming {
    /// Duration in ms.
    pub duration_ms: f64,
    /// Disposal ("none" | "background" | "previous").
    pub disposal: String,
    /// Blend ("source" | "over").
    pub blend: String,
    /// Canvas offset x (frame may be a sub-rectangle for GIF/APNG).
    pub x: u32,
    /// Canvas offset y.
    pub y: u32,
}

/// A decoded raster at source precision.
#[derive(Debug, Clone, PartialEq)]
pub struct Raster {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Channels (1–4 for Gray/GA/RGB/RGBA, 4 for CMYK).
    pub channels: u8,
    /// Pixel model.
    pub model: PixelModel,
    /// Alpha mode.
    pub alpha: AlphaMode,
    /// Nominal precision of the *source* (may be Int10/Int12 while samples are stored U16).
    pub source_precision: SamplePrecision,
    /// Samples.
    pub samples: Samples,
    /// Colour interpretation.
    pub color: ColorInfo,
    /// Timing when part of an animation.
    pub timing: Option<FrameTiming>,
}

impl Raster {
    /// Construct with validation of buffer length.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        width: u32,
        height: u32,
        channels: u8,
        model: PixelModel,
        alpha: AlphaMode,
        source_precision: SamplePrecision,
        samples: Samples,
        color: ColorInfo,
    ) -> Result<Self, DoError> {
        let expected = width as usize * height as usize * channels as usize;
        if samples.len() != expected {
            return Err(DoError::new(
                ErrorCode::Internal,
                format!(
                    "raster buffer length {} does not match {width}x{height}x{channels}={expected}",
                    samples.len()
                ),
            ));
        }
        if channels == 0 || channels > 4 {
            return Err(DoError::internal(format!(
                "unsupported channel count {channels}"
            )));
        }
        Ok(Self {
            width,
            height,
            channels,
            model,
            alpha,
            source_precision,
            samples,
            color,
            timing: None,
        })
    }

    /// Has an alpha channel.
    pub fn has_alpha(&self) -> bool {
        !matches!(self.alpha, AlphaMode::None)
    }

    /// Row stride in bytes.
    pub fn stride_bytes(&self) -> usize {
        self.width as usize * self.channels as usize * self.samples.bytes_per_sample()
    }

    /// Maximum nominal sample value for integer buffers (255, 65535) or 1.0 for float.
    pub fn nominal_max(&self) -> f64 {
        match self.samples {
            Samples::U8(_) => 255.0,
            Samples::U16(_) => 65535.0,
            Samples::F32(_) => 1.0,
        }
    }

    /// Convert to f32 normalised 0..1 (integer buffers) — explicit precision change.
    pub fn to_f32(&self) -> Raster {
        let samples = match &self.samples {
            Samples::U8(v) => Samples::F32(v.iter().map(|&x| x as f32 / 255.0).collect()),
            Samples::U16(v) => Samples::F32(v.iter().map(|&x| x as f32 / 65535.0).collect()),
            Samples::F32(v) => Samples::F32(v.clone()),
        };
        Raster {
            samples,
            ..self.clone()
        }
    }

    /// Quantise to 8-bit with rounding — explicit precision reduction (never implicit).
    pub fn quantize_u8(&self) -> Raster {
        let samples = match &self.samples {
            Samples::U8(v) => Samples::U8(v.clone()),
            Samples::U16(v) => Samples::U8(
                v.iter()
                    .map(|&x| ((x as u32 * 255 + 32767) / 65535) as u8)
                    .collect(),
            ),
            Samples::F32(v) => Samples::U8(
                v.iter()
                    .map(|&x| (x.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
                    .collect(),
            ),
        };
        Raster {
            samples,
            source_precision: SamplePrecision::Int8,
            ..self.clone()
        }
    }

    /// Exact sample comparison at native precision. Returns (mismatches, max_abs_diff).
    pub fn compare_exact(&self, other: &Raster) -> Result<(u64, f64), DoError> {
        if self.width != other.width
            || self.height != other.height
            || self.channels != other.channels
        {
            return Err(DoError::new(
                ErrorCode::VerificationFailed,
                format!(
                    "geometry mismatch: {}x{}x{} vs {}x{}x{}",
                    self.width,
                    self.height,
                    self.channels,
                    other.width,
                    other.height,
                    other.channels
                ),
            ));
        }
        if self.samples.format() != other.samples.format() {
            return Err(DoError::new(
                ErrorCode::VerificationFailed,
                "sample format mismatch",
            ));
        }
        let mut mismatches = 0u64;
        let mut max_abs = 0f64;
        for i in 0..self.samples.len() {
            let a = self.samples.get_f64(i);
            let b = other.samples.get_f64(i);
            if a != b {
                mismatches += 1;
                max_abs = max_abs.max((a - b).abs());
            }
        }
        Ok((mismatches, max_abs))
    }
}

/// Multi-frame decoded image.
#[derive(Debug, Clone, PartialEq)]
pub struct RasterSequence {
    /// Canvas width.
    pub canvas_width: u32,
    /// Canvas height.
    pub canvas_height: u32,
    /// Frames (already composited to full canvas unless `sub_rect_frames`).
    pub frames: Vec<Raster>,
    /// True if frames carry `timing` and represent an animation.
    pub is_animation: bool,
    /// Loop count (0 = infinite).
    pub loop_count: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantize_rounds() {
        let r = Raster::new(
            2,
            1,
            1,
            PixelModel::Gray,
            AlphaMode::None,
            SamplePrecision::Int16,
            Samples::U16(vec![0, 65535]),
            ColorInfo::default(),
        )
        .unwrap();
        assert_eq!(r.quantize_u8().samples, Samples::U8(vec![0, 255]));
    }

    #[test]
    fn compare_exact_counts() {
        let a = Raster::new(
            2,
            1,
            1,
            PixelModel::Gray,
            AlphaMode::None,
            SamplePrecision::Int8,
            Samples::U8(vec![1, 2]),
            ColorInfo::default(),
        )
        .unwrap();
        let b = Raster::new(
            2,
            1,
            1,
            PixelModel::Gray,
            AlphaMode::None,
            SamplePrecision::Int8,
            Samples::U8(vec![1, 5]),
            ColorInfo::default(),
        )
        .unwrap();
        assert_eq!(a.compare_exact(&b).unwrap(), (1, 3.0));
    }
}
