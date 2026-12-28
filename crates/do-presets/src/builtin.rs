//! The six shipped presets.
//!
//! Every one of them is a real `ExportSettings` value: the parameters below are the actual
//! fields the codec adapters read, not decorative labels. The names are fixed by the brief
//! (§9 Presets) and are asserted by a test, because the frontend and the acceptance checks
//! refer to them by name.
//!
//! Deliberate choices worth stating:
//!
//! * **Verified Pixel Lossless** is PNG with `transparent_pixels: Preserve` and no palette
//!   quantisation, under the `DecodedSampleLossless` contract — hidden RGB under fully
//!   transparent pixels is kept, which is exactly what "pixel lossless" has to mean.
//! * **Reversible JPEG Archive** is JPEG XL in `JpegReconstruction` mode under the
//!   `ReversibleJpegStorage` contract. It is *not* a distance-based preset, and it only
//!   applies to eligible JPEG sources — validation says so rather than falling back to a
//!   lossy encode.
//! * **High Fidelity** is JXL at Butteraugli distance 0.8, effort 8. Distance 0.8 is
//!   lossy. It is labelled `VisuallySimilarLossy`, never "archival" or "lossless".
//! * **Print Geometry 300 DPI** changes *metadata only*: it sets the density to 300 ppi,
//!   performs no resampling, and forbids upscaling, so it can never invent detail.

use do_types::geometry::{
    DensityChange, DensityUnit, GeometrySettings, OrientationPolicy, ResampleKernel, ResizeMode,
    RoundingPolicy,
};
use do_types::metadata::MetadataSettings;
use do_types::params::{
    AvifChroma, AvifParams, AvifRange, EncodeParams, JpegChroma, JpegEngine, JpegParams,
    JpegQuality, JpegScanScript, JxlMode, JxlParams, MozjpegOptions, PngParams,
    TransparentPixelPolicy,
};
use do_types::preset::{Preset, PRESET_SCHEMA_VERSION};
use do_types::settings::{
    ExportSettings, Locks, LossContract, MultiImageSettings, Preprocess, SETTINGS_SCHEMA_VERSION,
};

/// Exact display names of the built-in presets, in the order the brief lists them.
pub const BUILTIN_NAMES: [&str; 6] = [
    "Web Balanced",
    "Web Small",
    "High Fidelity",
    "Verified Pixel Lossless",
    "Reversible JPEG Archive",
    "Print Geometry 300 DPI",
];

/// Stable ids. Fixed constants (not generated) so that a project or an app-settings file
/// referring to a built-in preset keeps working across installs and versions.
pub const BUILTIN_IDS: [&str; 6] = [
    "00000000-0000-4000-8000-000000000001",
    "00000000-0000-4000-8000-000000000002",
    "00000000-0000-4000-8000-000000000003",
    "00000000-0000-4000-8000-000000000004",
    "00000000-0000-4000-8000-000000000005",
    "00000000-0000-4000-8000-000000000006",
];

/// True if `id` belongs to a built-in preset (built-ins cannot be overwritten or deleted).
pub fn is_builtin_id(id: &str) -> bool {
    BUILTIN_IDS.contains(&id)
}

fn base(contract: LossContract, encode: EncodeParams) -> ExportSettings {
    ExportSettings {
        schema_version: SETTINGS_SCHEMA_VERSION,
        contract,
        locks: Locks::default(),
        encode,
        geometry: GeometrySettings::default(),
        color: Default::default(),
        metadata: MetadataSettings::default(),
        preprocess: Preprocess::default(),
        multi_image: MultiImageSettings::default(),
        only_keep_smaller: false,
        flatten_rgb: None,
    }
}

fn preset(index: usize, description: &str, settings: ExportSettings) -> Preset {
    Preset {
        schema_version: PRESET_SCHEMA_VERSION,
        id: BUILTIN_IDS[index].to_string(),
        name: BUILTIN_NAMES[index].to_string(),
        description: description.to_string(),
        builtin: true,
        settings,
        // Built-ins are code, not user data; the timestamp is the epoch so it never
        // looks like the user edited them.
        modified_at: "1970-01-01T00:00:00Z".to_string(),
    }
}

/// Web Balanced — MozJPEG quality 82, 4:2:0, MozJPEG-optimised progressive scans,
/// fitted inside 2048×2048 with Lanczos3, no upscaling.
fn web_balanced() -> Preset {
    let mut s = base(
        LossContract::VisuallySimilarLossy,
        EncodeParams::Jpeg(JpegParams {
            engine: JpegEngine::Mozjpeg,
            quality: JpegQuality::Quality { value: 82 },
            chroma: JpegChroma::Yuv420,
            grayscale: false,
            scan_script: JpegScanScript::MozjpegOptimizedScans,
            optimize_coding: true,
            mozjpeg: MozjpegOptions::default(),
            jpegli: Default::default(),
            lossless_transform: None,
        }),
    );
    s.geometry = GeometrySettings {
        orientation: OrientationPolicy::Apply,
        crop: None,
        resize: ResizeMode::FitWithin {
            width: 2048,
            height: 2048,
        },
        kernel: ResampleKernel::Lanczos3,
        rounding: RoundingPolicy::Nearest,
        density: DensityChange::Preserve,
        allow_upscale: false,
        premultiply_for_filtering: true,
    };
    preset(
        0,
        "MozJPEG quality 82 with 4:2:0 chroma and optimised progressive scans, fitted \
         inside 2048 px. A general-purpose web export.",
        s,
    )
}

/// Web Small — AVIF quality 45, speed 6, fitted inside 1600×1600.
fn web_small() -> Preset {
    let mut s = base(
        LossContract::VisuallySimilarLossy,
        EncodeParams::Avif(AvifParams {
            lossless: false,
            quality: 45,
            alpha_quality: 90,
            speed: 6,
            bit_depth: 8,
            chroma: AvifChroma::Yuv420,
            range: AvifRange::Full,
            sharp_yuv: true,
            tile_rows_log2: 0,
            tile_cols_log2: 0,
            autotiling: true,
            jobs: 0,
            cicp: None,
            aom_tune: None,
        }),
    );
    s.geometry = GeometrySettings {
        orientation: OrientationPolicy::Apply,
        crop: None,
        resize: ResizeMode::FitWithin {
            width: 1600,
            height: 1600,
        },
        kernel: ResampleKernel::Lanczos3,
        rounding: RoundingPolicy::Nearest,
        density: DensityChange::Preserve,
        allow_upscale: false,
        premultiply_for_filtering: true,
    };
    preset(
        1,
        "AVIF quality 45 at speed 6, fitted inside 1600 px. Smallest files of the web \
         presets; requires the bundled avifenc helper.",
        s,
    )
}

/// High Fidelity — JPEG XL VarDCT at Butteraugli distance 0.8, effort 8. Lossy.
fn high_fidelity() -> Preset {
    let s = base(
        LossContract::VisuallySimilarLossy,
        EncodeParams::Jxl(JxlParams {
            mode: JxlMode::VarDct,
            distance: 0.8,
            effort: 8,
            decoding_speed: 0,
            progressive: true,
            alpha_distance: Some(0.0),
            alpha_premultiplied: false,
            keep_original_colorspace: false,
            container: false,
            store_jpeg_metadata: false,
            photon_noise_iso: 0.0,
            bit_depth: None,
        }),
    );
    preset(
        2,
        "JPEG XL at Butteraugli distance 0.8 and effort 8; the alpha channel is coded at \
         distance 0. Distance 0.8 is lossy — visually close, not sample-identical.",
        s,
    )
}

/// Verified Pixel Lossless — PNG, no palette, hidden RGB preserved, verified numerically.
fn verified_pixel_lossless() -> Preset {
    let mut s = base(
        LossContract::DecodedSampleLossless,
        EncodeParams::Png(PngParams {
            level: 4,
            filters: vec![],
            deflate: Default::default(),
            interlace: false,
            reduce_representation: true,
            palette: None,
            transparent_pixels: TransparentPixelPolicy::Preserve,
            strip_safe_chunks: false,
            bit_depth: None,
        }),
    );
    s.locks = Locks {
        samples: true,
        alpha: true,
        metadata: false,
        geometry: true,
    };
    preset(
        3,
        "PNG with no palette quantisation and no representation loss: every sample, the \
         alpha channel and the RGB hidden under fully transparent pixels are preserved and \
         checked numerically against the source.",
        s,
    )
}

/// Reversible JPEG Archive — JXL JPEG reconstruction. Only for eligible JPEG sources.
fn reversible_jpeg_archive() -> Preset {
    let mut s = base(
        LossContract::ReversibleJpegStorage,
        EncodeParams::Jxl(JxlParams {
            mode: JxlMode::JpegReconstruction,
            distance: 0.0,
            effort: 9,
            decoding_speed: 0,
            progressive: false,
            alpha_distance: None,
            alpha_premultiplied: false,
            keep_original_colorspace: true,
            container: true,
            store_jpeg_metadata: true,
            photon_noise_iso: 0.0,
            bit_depth: None,
        }),
    );
    s.locks = Locks {
        samples: true,
        alpha: true,
        metadata: true,
        geometry: true,
    };
    preset(
        4,
        "Stores an existing JPEG inside JPEG XL so the original JPEG file can be \
         reconstructed byte for byte. Applies only to eligible JPEG sources; other inputs \
         are reported, not re-encoded.",
        s,
    )
}

/// Print Geometry 300 DPI — density metadata only, no resampling, no upscaling.
fn print_geometry_300dpi() -> Preset {
    let mut s = base(
        LossContract::DecodedSampleLossless,
        EncodeParams::Tiff(Default::default()),
    );
    s.geometry = GeometrySettings {
        orientation: OrientationPolicy::Apply,
        crop: None,
        resize: ResizeMode::None,
        kernel: ResampleKernel::Lanczos3,
        rounding: RoundingPolicy::Nearest,
        density: DensityChange::Set {
            x: 300.0,
            y: 300.0,
            unit: DensityUnit::PerInch,
        },
        allow_upscale: false,
        premultiply_for_filtering: false,
    };
    s.locks = Locks {
        samples: true,
        alpha: true,
        metadata: false,
        geometry: false,
    };
    preset(
        5,
        "TIFF with LZW compression, tagged 300 pixels per inch, resampling nothing: the \
         pixel dimensions are unchanged and upscaling is disabled, so the physical print \
         size follows from the pixels you already have.",
        s,
    )
}

/// All six built-in presets, in brief order.
pub fn builtin_presets() -> Vec<Preset> {
    vec![
        web_balanced(),
        web_small(),
        high_fidelity(),
        verified_pixel_lossless(),
        reversible_jpeg_archive(),
        print_geometry_300dpi(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_types::Format;

    #[test]
    fn names_and_ids_match_the_brief_exactly() {
        let ps = builtin_presets();
        assert_eq!(ps.len(), 6);
        for (i, p) in ps.iter().enumerate() {
            assert_eq!(p.name, BUILTIN_NAMES[i]);
            assert_eq!(p.id, BUILTIN_IDS[i]);
            assert!(p.builtin);
            assert!(is_builtin_id(&p.id));
            assert_eq!(p.schema_version, PRESET_SCHEMA_VERSION);
        }
    }

    #[test]
    fn web_balanced_is_mozjpeg_q82_420_progressive_fit_2048() {
        let p = web_balanced();
        let EncodeParams::Jpeg(j) = &p.settings.encode else {
            panic!("not JPEG")
        };
        assert_eq!(j.engine, JpegEngine::Mozjpeg);
        assert_eq!(j.quality, JpegQuality::Quality { value: 82 });
        assert_eq!(j.chroma, JpegChroma::Yuv420);
        assert_eq!(j.scan_script, JpegScanScript::MozjpegOptimizedScans);
        assert_eq!(
            p.settings.geometry.resize,
            ResizeMode::FitWithin {
                width: 2048,
                height: 2048
            }
        );
        assert!(!p.settings.geometry.allow_upscale);
    }

    #[test]
    fn web_small_is_avif_q45_speed6_fit_1600() {
        let p = web_small();
        let EncodeParams::Avif(a) = &p.settings.encode else {
            panic!("not AVIF")
        };
        assert_eq!(a.quality, 45);
        assert_eq!(a.speed, 6);
        assert_eq!(
            p.settings.geometry.resize,
            ResizeMode::FitWithin {
                width: 1600,
                height: 1600
            }
        );
    }

    #[test]
    fn high_fidelity_is_jxl_distance_0_8_effort_8_and_labelled_lossy() {
        let p = high_fidelity();
        let EncodeParams::Jxl(j) = &p.settings.encode else {
            panic!("not JXL")
        };
        assert_eq!(j.mode, JxlMode::VarDct);
        assert!((j.distance - 0.8).abs() < 1e-6);
        assert_eq!(j.effort, 8);
        assert_eq!(p.settings.contract, LossContract::VisuallySimilarLossy);
        // The brief forbids calling a distance-based preset archival/lossless.
        let text = format!("{} {}", p.name, p.description).to_lowercase();
        assert!(!text.contains("archiv"));
        assert!(!text.contains("lossless"), "{text}");
    }

    #[test]
    fn verified_pixel_lossless_preserves_hidden_rgb_under_a_sample_lossless_contract() {
        let p = verified_pixel_lossless();
        let EncodeParams::Png(png) = &p.settings.encode else {
            panic!("not PNG")
        };
        assert_eq!(png.transparent_pixels, TransparentPixelPolicy::Preserve);
        assert!(png.palette.is_none());
        assert_eq!(p.settings.contract, LossContract::DecodedSampleLossless);
        assert!(p.settings.encode.claims_lossless());
        assert!(p.settings.locks.samples && p.settings.locks.alpha);
        assert_eq!(p.settings.encode.format(), Format::Png);
    }

    #[test]
    fn reversible_jpeg_archive_uses_jpeg_reconstruction() {
        let p = reversible_jpeg_archive();
        let EncodeParams::Jxl(j) = &p.settings.encode else {
            panic!("not JXL")
        };
        assert_eq!(j.mode, JxlMode::JpegReconstruction);
        assert!(j.store_jpeg_metadata);
        assert_eq!(p.settings.contract, LossContract::ReversibleJpegStorage);
    }

    #[test]
    fn print_geometry_sets_300_ppi_and_resamples_nothing() {
        let p = print_geometry_300dpi();
        assert_eq!(
            p.settings.geometry.density,
            DensityChange::Set {
                x: 300.0,
                y: 300.0,
                unit: DensityUnit::PerInch
            }
        );
        assert_eq!(p.settings.geometry.resize, ResizeMode::None);
        assert!(!p.settings.geometry.allow_upscale);
    }
}
