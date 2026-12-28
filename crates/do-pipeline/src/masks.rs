//! Protection masks: feathered regions that exclude pixels from **preprocessing**.
//!
//! ⚠ **What a protection mask is not.** These masks affect denoise and sharpen only.
//! They do *not* alter the encoder's quantisation model: a JPEG protection region does
//! not become a lower quantiser for that block, and nothing here is region-of-interest
//! coding. Codec ROI is a separate, per-backend feature and is exposed only where a
//! tested mapping exists. See `docs/dev/pipeline.md`.
//!
//! A mask is rasterised to one `f32` protection value per pixel:
//! `0.0` = fully processed, `1.0` = fully protected. Coverage inside a polygon comes from
//! the even-odd rule; the boundary is then feathered with a three-pass box blur (a close,
//! separable approximation of a Gaussian with the requested radius) and scaled by the
//! region's `strength`. `invert` protects everything the regions do not cover.

use do_types::settings::{MaskRegion, ProtectionMasks};

/// A per-pixel protection map.
#[derive(Debug, Clone, PartialEq)]
pub struct MaskMap {
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
    /// Protection 0..1, row-major.
    pub values: Vec<f32>,
}

impl MaskMap {
    /// Protection at a pixel.
    pub fn at(&self, x: u32, y: u32) -> f32 {
        self.values[(y as usize) * (self.width as usize) + x as usize]
    }
    /// True when nothing is protected anywhere.
    pub fn is_empty(&self) -> bool {
        self.values.iter().all(|&v| v <= 0.0)
    }
    /// Blend `processed` back over `original` according to the protection map.
    ///
    /// `channels` samples per pixel; the blend is applied to every channel including
    /// alpha, because a partially protected pixel must stay internally consistent.
    pub fn blend(&self, original: &[f32], processed: &mut [f32], channels: usize) {
        for (i, &p) in self.values.iter().enumerate() {
            if p <= 0.0 {
                continue;
            }
            let p = p.min(1.0);
            let base = i * channels;
            for c in 0..channels {
                let o = original[base + c];
                let v = processed[base + c];
                processed[base + c] = v + (o - v) * p;
            }
        }
    }
}

/// True if the point is inside the polygon (even-odd rule).
fn point_in_polygon(px: f32, py: f32, points: &[[f32; 2]]) -> bool {
    let n = points.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = (points[i][0], points[i][1]);
        let (xj, yj) = (points[j][0], points[j][1]);
        if (yi > py) != (yj > py) {
            let t = (py - yi) / (yj - yi);
            if px < xi + t * (xj - xi) {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

/// One separable box-blur pass with radius `r`, in place, using a scratch buffer.
fn box_blur_pass(values: &mut [f32], w: usize, h: usize, r: usize, scratch: &mut [f32]) {
    if r == 0 {
        return;
    }
    let denom = (2 * r + 1) as f32;
    // Horizontal.
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let mut sum = 0.0;
            for k in 0..=(2 * r) {
                let sx = (x + k).saturating_sub(r).min(w - 1);
                sum += values[row + sx];
            }
            scratch[row + x] = sum / denom;
        }
    }
    // Vertical.
    for x in 0..w {
        for y in 0..h {
            let mut sum = 0.0;
            for k in 0..=(2 * r) {
                let sy = (y + k).saturating_sub(r).min(h - 1);
                sum += scratch[sy * w + x];
            }
            values[y * w + x] = sum / denom;
        }
    }
}

/// Rasterise one region into an accumulator, taking the maximum where regions overlap.
fn rasterise_region(region: &MaskRegion, width: u32, height: u32, into: &mut [f32]) {
    let (w, h) = (width as usize, height as usize);
    let mut cover = vec![0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            // Sample at the pixel centre.
            if point_in_polygon(x as f32 + 0.5, y as f32 + 0.5, &region.points) {
                cover[y * w + x] = 1.0;
            }
        }
    }
    if region.feather_px > 0.0 {
        // Three box passes of radius r approximate a Gaussian of sigma ≈ r.
        let r = region.feather_px.round().max(0.0) as usize;
        let r = r.min(w.max(h));
        if r > 0 {
            let mut scratch = vec![0f32; w * h];
            for _ in 0..3 {
                box_blur_pass(&mut cover, w, h, r, &mut scratch);
            }
        }
    }
    let strength = region.strength.clamp(0.0, 1.0);
    for (dst, c) in into.iter_mut().zip(cover.iter()) {
        let v = c * strength;
        if v > *dst {
            *dst = v;
        }
    }
}

/// Build the protection map for an image of this size.
///
/// Coordinates are in **oriented, pre-resize** pixel space, matching
/// [`do_types::settings::MaskRegion`]'s documentation. Callers that resize must scale the
/// map themselves (the pipeline applies preprocessing before resize for denoise and after
/// resize for sharpen, and rebuilds the map at the size it needs).
pub fn build(masks: &ProtectionMasks, width: u32, height: u32) -> Option<MaskMap> {
    let enabled: Vec<&MaskRegion> = masks.regions.iter().filter(|r| r.enabled).collect();
    if enabled.is_empty() && !masks.invert {
        return None;
    }
    let n = width as usize * height as usize;
    let mut values = vec![0f32; n];
    for r in &enabled {
        rasterise_region(r, width, height, &mut values);
    }
    if masks.invert {
        // "Protect everything except the regions": the strongest region strength in play
        // sets the ceiling so an inverted set of half-strength regions is still
        // half-strength protection outside them.
        let ceiling = enabled
            .iter()
            .map(|r| r.strength.clamp(0.0, 1.0))
            .fold(0.0f32, f32::max);
        let ceiling = if enabled.is_empty() { 1.0 } else { ceiling };
        for v in values.iter_mut() {
            *v = (ceiling - *v).max(0.0);
        }
    }
    Some(MaskMap {
        width,
        height,
        values,
    })
}

/// Resample a protection map to another size with bilinear interpolation.
///
/// Used when the same mask has to apply after a resize; it is a resampling of a
/// *coverage* map, not of image data, so a simple bilinear filter is appropriate.
pub fn scale_to(map: &MaskMap, width: u32, height: u32) -> MaskMap {
    if map.width == width && map.height == height {
        return map.clone();
    }
    let (sw, sh) = (map.width as f32, map.height as f32);
    let mut values = vec![0f32; width as usize * height as usize];
    for y in 0..height {
        let sy = ((y as f32 + 0.5) * sh / height as f32 - 0.5).max(0.0);
        let y0 = sy.floor() as u32;
        let y1 = (y0 + 1).min(map.height - 1);
        let fy = sy - y0 as f32;
        for x in 0..width {
            let sx = ((x as f32 + 0.5) * sw / width as f32 - 0.5).max(0.0);
            let x0 = sx.floor() as u32;
            let x1 = (x0 + 1).min(map.width - 1);
            let fx = sx - x0 as f32;
            let v = map.at(x0, y0) * (1.0 - fx) * (1.0 - fy)
                + map.at(x1, y0) * fx * (1.0 - fy)
                + map.at(x0, y1) * (1.0 - fx) * fy
                + map.at(x1, y1) * fx * fy;
            values[y as usize * width as usize + x as usize] = v;
        }
    }
    MaskMap {
        width,
        height,
        values,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect_region(x0: f32, y0: f32, x1: f32, y1: f32, feather: f32, strength: f32) -> MaskRegion {
        MaskRegion {
            id: "r1".to_string(),
            name: "region".to_string(),
            points: vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]],
            feather_px: feather,
            strength,
            enabled: true,
        }
    }

    #[test]
    fn a_hard_rectangle_protects_exactly_its_interior() {
        let masks = ProtectionMasks {
            regions: vec![rect_region(2.0, 2.0, 6.0, 6.0, 0.0, 1.0)],
            invert: false,
        };
        let m = build(&masks, 8, 8).unwrap();
        assert_eq!(m.at(3, 3), 1.0);
        assert_eq!(m.at(0, 0), 0.0);
        assert_eq!(m.at(7, 7), 0.0);
    }

    #[test]
    fn disabled_regions_produce_no_map() {
        let mut r = rect_region(0.0, 0.0, 4.0, 4.0, 0.0, 1.0);
        r.enabled = false;
        assert!(build(
            &ProtectionMasks {
                regions: vec![r],
                invert: false
            },
            8,
            8
        )
        .is_none());
    }

    #[test]
    fn feathering_produces_a_gradient_at_the_boundary() {
        let masks = ProtectionMasks {
            regions: vec![rect_region(16.0, 16.0, 48.0, 48.0, 4.0, 1.0)],
            invert: false,
        };
        let m = build(&masks, 64, 64).unwrap();
        let inside = m.at(32, 32);
        let edge = m.at(16, 32);
        let outside = m.at(2, 32);
        assert!(inside > 0.9, "inside {inside}");
        assert!(edge > 0.05 && edge < 0.95, "edge {edge}");
        assert!(outside < 0.05, "outside {outside}");
    }

    #[test]
    fn strength_scales_the_protection() {
        let masks = ProtectionMasks {
            regions: vec![rect_region(1.0, 1.0, 7.0, 7.0, 0.0, 0.5)],
            invert: false,
        };
        let m = build(&masks, 8, 8).unwrap();
        assert!((m.at(4, 4) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn invert_protects_the_complement() {
        let masks = ProtectionMasks {
            regions: vec![rect_region(2.0, 2.0, 6.0, 6.0, 0.0, 1.0)],
            invert: true,
        };
        let m = build(&masks, 8, 8).unwrap();
        assert_eq!(m.at(4, 4), 0.0);
        assert_eq!(m.at(0, 0), 1.0);
    }

    #[test]
    fn blend_leaves_protected_pixels_at_their_original_value() {
        let masks = ProtectionMasks {
            regions: vec![rect_region(0.0, 0.0, 2.0, 2.0, 0.0, 1.0)],
            invert: false,
        };
        let m = build(&masks, 4, 1).unwrap();
        let original = vec![1.0f32, 1.0, 1.0, 1.0];
        let mut processed = vec![0.0f32, 0.0, 0.0, 0.0];
        m.blend(&original, &mut processed, 1);
        assert_eq!(processed[0], 1.0, "protected");
        assert_eq!(processed[1], 1.0, "protected");
        assert_eq!(processed[3], 0.0, "unprotected keeps the processed value");
    }

    #[test]
    fn scaling_a_map_keeps_its_range() {
        let masks = ProtectionMasks {
            regions: vec![rect_region(4.0, 4.0, 12.0, 12.0, 2.0, 1.0)],
            invert: false,
        };
        let m = build(&masks, 16, 16).unwrap();
        let s = scale_to(&m, 8, 8);
        assert_eq!((s.width, s.height), (8, 8));
        assert!(s.values.iter().all(|&v| (0.0..=1.0).contains(&v)));
        assert!(s.at(4, 4) > 0.5);
    }
}
