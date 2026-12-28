//! Histograms of the source, the processed reference and the decoded output.
//!
//! Two kinds are produced and they are never mixed up:
//!
//! * **source-referred** — the samples as they are, at their own precision, in their own
//!   colour space. This is what a pixel inspector needs and what clipping should be judged
//!   on, because clipping is a property of the encoding, not of the monitor.
//! * **display-referred** — the same image after [`do_color::to_display_srgb8`], i.e. what
//!   the user is looking at. `display_referred` on the result says which one it is and
//!   `interpretation` restates what was done, so a screenshot of the panel is unambiguous.

use do_raster::{Raster, Samples};
use do_types::capability::PixelModel;
use do_types::metrics::{Histogram, HistogramChannel, HistogramStage};

/// Default bin count (8-bit resolution is what the UI draws).
pub const DEFAULT_BINS: u32 = 256;

fn channel_names(model: PixelModel, channels: u8) -> Vec<String> {
    let base: &[&str] = match model {
        PixelModel::Gray => &["Gray"],
        PixelModel::GrayAlpha => &["Gray", "A"],
        PixelModel::Rgb | PixelModel::Ycbcr => &["R", "G", "B"],
        PixelModel::Rgba => &["R", "G", "B", "A"],
        PixelModel::Cmyk => &["C", "M", "Y", "K"],
        PixelModel::Indexed => &["Index"],
    };
    (0..channels as usize)
        .map(|i| {
            base.get(i)
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("channel {i}"))
        })
        .collect()
}

/// Compute a histogram.
///
/// Float samples are binned over 0..1; values outside that range are counted as clipped
/// rather than discarded, because an HDR or linear buffer legitimately exceeds 1.0 and
/// pretending otherwise would hide it.
pub fn compute(
    raster: &Raster,
    stage: HistogramStage,
    bins: u32,
    display_referred: bool,
    interpretation: impl Into<String>,
) -> Histogram {
    let bins = bins.clamp(2, 65_536);
    let ch = raster.channels as usize;
    let names = channel_names(raster.model, raster.channels);
    let mut channels: Vec<HistogramChannel> = names
        .into_iter()
        .map(|name| HistogramChannel {
            name,
            counts: vec![0u64; bins as usize],
            clipped_low: 0,
            clipped_high: 0,
        })
        .collect();

    let max_index = (bins - 1) as f64;
    let scale = match &raster.samples {
        Samples::U8(_) => 1.0 / 255.0,
        Samples::U16(_) => 1.0 / 65535.0,
        Samples::F32(_) => 1.0,
    };

    for i in 0..raster.samples.len() {
        let c = i % ch;
        let v = raster.samples.get_f64(i) * scale;
        if v <= 0.0 {
            channels[c].clipped_low += 1;
        }
        if v >= 1.0 {
            channels[c].clipped_high += 1;
        }
        let idx = (v.clamp(0.0, 1.0) * max_index).round() as usize;
        channels[c].counts[idx] += 1;
    }

    Histogram {
        stage,
        bins,
        channels,
        display_referred,
        interpretation: interpretation.into(),
        pixels: raster.width as u64 * raster.height as u64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_raster::ColorInfo;
    use do_types::capability::SamplePrecision;
    use do_types::inspect::AlphaMode;

    fn gray(values: Vec<u8>) -> Raster {
        let n = values.len() as u32;
        Raster::new(
            n,
            1,
            1,
            PixelModel::Gray,
            AlphaMode::None,
            SamplePrecision::Int8,
            Samples::U8(values),
            ColorInfo::default(),
        )
        .unwrap()
    }

    #[test]
    fn counts_land_in_the_right_bins_and_clipping_is_counted() {
        let h = compute(
            &gray(vec![0, 0, 128, 255]),
            HistogramStage::Source,
            256,
            false,
            "source samples",
        );
        assert_eq!(h.channels.len(), 1);
        assert_eq!(h.channels[0].counts[0], 2);
        assert_eq!(h.channels[0].counts[128], 1);
        assert_eq!(h.channels[0].counts[255], 1);
        assert_eq!(h.channels[0].clipped_low, 2);
        assert_eq!(h.channels[0].clipped_high, 1);
        assert_eq!(h.pixels, 4);
        assert!(!h.display_referred);
    }

    #[test]
    fn rgba_channels_are_named_and_separated() {
        let r = Raster::new(
            2,
            1,
            4,
            PixelModel::Rgba,
            AlphaMode::Straight,
            SamplePrecision::Int8,
            Samples::U8(vec![10, 20, 30, 40, 10, 20, 30, 40]),
            ColorInfo::default(),
        )
        .unwrap();
        let h = compute(&r, HistogramStage::Processed, 256, false, "x");
        assert_eq!(
            h.channels
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            vec!["R", "G", "B", "A"]
        );
        assert_eq!(h.channels[0].counts[10], 2);
        assert_eq!(h.channels[3].counts[40], 2);
    }

    #[test]
    fn float_values_above_one_are_reported_as_clipped_not_dropped() {
        let r = Raster::new(
            3,
            1,
            1,
            PixelModel::Gray,
            AlphaMode::None,
            SamplePrecision::Float32,
            Samples::F32(vec![-0.5, 0.5, 4.0]),
            ColorInfo::default(),
        )
        .unwrap();
        let h = compute(&r, HistogramStage::Source, 256, false, "linear f32");
        assert_eq!(h.channels[0].clipped_low, 1);
        assert_eq!(h.channels[0].clipped_high, 1);
        assert_eq!(h.channels[0].counts.iter().sum::<u64>(), 3);
    }

    #[test]
    fn bin_count_is_honoured() {
        let h = compute(
            &gray(vec![0, 255]),
            HistogramStage::Source,
            4,
            true,
            "srgb8",
        );
        assert_eq!(h.bins, 4);
        assert_eq!(h.channels[0].counts.len(), 4);
        assert_eq!(h.channels[0].counts[0], 1);
        assert_eq!(h.channels[0].counts[3], 1);
        assert!(h.display_referred);
    }
}
