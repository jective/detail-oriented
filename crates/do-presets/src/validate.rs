//! Validation of a preset against the capability registry of *this* build.
//!
//! The rule from the brief is absolute: a missing engine produces an actionable error, it
//! never produces a substitution. So this module answers "can this build do what the
//! preset asks for?" and nothing else — it does not repair, downgrade or re-target the
//! settings.

use do_types::capability::{CapabilityRegistry, Support};
use do_types::params::{EncodeParams, JxlMode};
use do_types::preset::{Preset, PresetValidation};
use do_types::settings::{ExportSettings, LossContract};
use do_types::{EngineId, Format};

/// Validate a preset. Returns the record the frontend shows next to it in the list.
///
/// `registry` is `None` when the capability probe has not succeeded (for example the
/// worker could not start). In that case validation reports one honest error per preset
/// rather than pretending everything works.
pub fn validate_preset(preset: &Preset, registry: Option<&CapabilityRegistry>) -> PresetValidation {
    let (errors, warnings) = match registry {
        Some(r) => validate_settings_against_registry(&preset.settings, r),
        None => (
            vec![
                "Codec capabilities are unknown in this session, so this preset could not be \
                 checked. Restart the app or see About › Codec Capabilities."
                    .to_string(),
            ],
            Vec::new(),
        ),
    };
    PresetValidation {
        id: preset.id.clone(),
        errors,
        warnings,
        unknown_settings: Vec::new(),
        migrated_from: None,
    }
}

/// Validate settings against a registry, returning `(errors, warnings)`.
///
/// Errors make the settings unusable in this build. Warnings are things the user should
/// know but that do not block the export.
pub fn validate_settings_against_registry(
    settings: &ExportSettings,
    registry: &CapabilityRegistry,
) -> (Vec<String>, Vec<String>) {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let format = settings.encode.format();

    // ---- destination format ---------------------------------------------------------
    match registry.format(format) {
        None => errors.push(format!(
            "This build has no contract for {} at all.",
            format.display_name()
        )),
        Some(cap) => {
            if cap.encode.is_none() {
                errors.push(format!(
                    "This build cannot write {}. Choose a different destination format.",
                    format.display_name()
                ));
            }
            if let Some(gate) = &cap.encode_gate {
                errors.push(format!(
                    "Writing {} is unavailable in this build: {gate}",
                    format.display_name()
                ));
            }
        }
    }

    // ---- primary engine -------------------------------------------------------------
    let primary = settings.encode.primary_engine();
    check_engine(
        registry,
        primary,
        &mut errors,
        "the encoder for this preset",
    );

    // ---- engines implied by particular parameters ------------------------------------
    for (engine, why) in implied_engines(&settings.encode) {
        check_engine(registry, engine, &mut errors, why);
    }

    // ---- contract consistency --------------------------------------------------------
    match settings.contract {
        LossContract::DecodedSampleLossless | LossContract::OriginalPreservation => {
            if !settings.encode.claims_lossless() {
                errors.push(format!(
                    "These settings declare a sample-lossless contract but the {} parameters \
                     are lossy.",
                    format.display_name()
                ));
            }
            if let Some(cap) = registry.format(format) {
                if let Some(enc) = &cap.encode {
                    match enc.lossless.support {
                        Support::Supported => {}
                        Support::NotInEngine => errors.push(format!(
                            "The bundled {} encoder cannot produce a verified lossless output{}.",
                            format.display_name(),
                            note(&enc.lossless.note)
                        )),
                        Support::NotInFormat => errors.push(format!(
                            "{} cannot represent a lossless encoding of this source{}.",
                            format.display_name(),
                            note(&enc.lossless.note)
                        )),
                        Support::Gated => warnings.push(format!(
                            "Lossless {} is gated in this build{}.",
                            format.display_name(),
                            note(&enc.lossless.note)
                        )),
                    }
                }
            }
        }
        LossContract::ReversibleJpegStorage => {
            let ok = matches!(
                &settings.encode,
                EncodeParams::Jxl(j) if j.mode == JxlMode::JpegReconstruction
            );
            if !ok {
                errors.push(
                    "The reversible-JPEG contract requires JPEG XL in JPEG-reconstruction mode."
                        .to_string(),
                );
            } else {
                warnings.push(
                    "Applies only to eligible JPEG sources (Huffman-coded, 8-bit, no \
                     arithmetic coding). Other sources are reported, not re-encoded."
                        .to_string(),
                );
            }
        }
        LossContract::AppearanceOptimization | LossContract::VisuallySimilarLossy => {}
    }

    // ---- lock conflicts --------------------------------------------------------------
    if settings.locks.samples && !settings.encode.claims_lossless() {
        errors.push(
            "The sample lock is on but the encoder parameters are lossy. Turn the lock off \
             or choose lossless parameters."
                .to_string(),
        );
    }
    if settings.locks.geometry
        && !matches!(
            settings.geometry.resize,
            do_types::geometry::ResizeMode::None
        )
    {
        errors.push("The geometry lock is on but the settings request a resize.".to_string());
    }
    if settings.locks.geometry && settings.geometry.crop.is_some() {
        errors.push("The geometry lock is on but the settings request a crop.".to_string());
    }

    (errors, warnings)
}

fn note(n: &Option<String>) -> String {
    match n {
        Some(s) => format!(" ({s})"),
        None => String::new(),
    }
}

fn check_engine(registry: &CapabilityRegistry, id: EngineId, errors: &mut Vec<String>, role: &str) {
    match registry.engine(id) {
        None => errors.push(format!(
            "{role} ({id:?}) is not present in this build. No other codec is substituted."
        )),
        Some(info) if !info.available => {
            let reason = info
                .unavailable_reason
                .clone()
                .unwrap_or_else(|| "no reason reported by the probe".to_string());
            errors.push(format!("{role} ({}) is unavailable: {reason}", info.name));
        }
        Some(_) => {}
    }
}

/// Engines a parameter set needs in addition to its primary encoder.
fn implied_engines(params: &EncodeParams) -> Vec<(EngineId, &'static str)> {
    let mut v = Vec::new();
    match params {
        EncodeParams::Png(p) => {
            if p.palette.is_some() {
                v.push((EngineId::Imagequant, "the palette quantiser"));
            }
        }
        EncodeParams::Apng(p) => {
            if p.png.palette.is_some() {
                v.push((EngineId::Imagequant, "the palette quantiser"));
            }
        }
        EncodeParams::Gif(_) => {
            v.push((EngineId::Imagequant, "the GIF palette quantiser"));
        }
        EncodeParams::Jxl(j) if j.mode == JxlMode::JpegReconstruction => {
            v.push((EngineId::Libjxl, "JPEG-XL JPEG reconstruction"));
        }
        _ => {}
    }
    v
}

/// Formats a preset may legally target (i.e. those `EncodeParams` can represent).
pub fn encodable_formats() -> Vec<Format> {
    Format::ALL
        .into_iter()
        .filter(|f| EncodeParams::default_for(*f).is_some())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_types::capability::{
        EngineInfo, EngineKind, FormatCapability, ResourceLimits, SideContract, SupportNote,
    };
    use std::collections::BTreeMap;

    fn engine(id: EngineId, available: bool) -> EngineInfo {
        EngineInfo {
            id,
            name: format!("{id:?}"),
            version: "1.0-test".into(),
            kind: EngineKind::InProcess,
            license: "GPL-3.0-or-later".into(),
            available,
            unavailable_reason: if available {
                None
            } else {
                Some("not built in this configuration".into())
            },
            path: None,
        }
    }

    fn side(lossless: SupportNote) -> SideContract {
        SideContract {
            engines: vec![],
            pixel_models: vec![],
            precisions: vec![],
            alpha: SupportNote::yes(),
            premultiplied_alpha: SupportNote::yes(),
            animation: SupportNote::yes(),
            pages: SupportNote::yes(),
            layers: SupportNote::not_in_format("n/a"),
            metadata: vec![],
            icc: SupportNote::yes(),
            hdr: SupportNote::yes(),
            lossless,
            max_dimension: 65_500,
            limitations: vec![],
        }
    }

    fn registry(formats: Vec<FormatCapability>, engines: Vec<EngineInfo>) -> CapabilityRegistry {
        CapabilityRegistry {
            app_version: "0.1.0".into(),
            target: "x86_64-pc-windows-msvc".into(),
            engines,
            formats,
            parameters: BTreeMap::new(),
            limits: ResourceLimits::default(),
            probed_at: "1970-01-01T00:00:00Z".into(),
        }
    }

    fn full_registry() -> CapabilityRegistry {
        let formats = encodable_formats()
            .into_iter()
            .map(|f| FormatCapability {
                format: f,
                decode: Some(side(SupportNote::yes())),
                encode: Some(side(SupportNote::yes())),
                unsupported_variants: vec![],
                encode_gate: None,
            })
            .collect();
        let engines = [
            EngineId::Mozjpeg,
            EngineId::Oxipng,
            EngineId::Libwebp,
            EngineId::LibavifTools,
            EngineId::Libjxl,
            EngineId::Libvips,
            EngineId::ImageCrate,
            EngineId::PngCrate,
            EngineId::Imagequant,
            EngineId::LibheifHelper,
        ]
        .into_iter()
        .map(|e| engine(e, true))
        .collect();
        registry(formats, engines)
    }

    #[test]
    fn every_builtin_validates_against_a_fully_capable_build() {
        let r = full_registry();
        for p in crate::builtin::builtin_presets() {
            let v = validate_preset(&p, Some(&r));
            assert!(v.errors.is_empty(), "{}: {:?}", p.name, v.errors);
        }
    }

    #[test]
    fn missing_engine_is_an_error_and_never_a_substitution() {
        let mut r = full_registry();
        for e in r.engines.iter_mut() {
            if e.id == EngineId::LibavifTools {
                *e = engine(EngineId::LibavifTools, false);
            }
        }
        let web_small = crate::builtin::builtin_presets().remove(1);
        let v = validate_preset(&web_small, Some(&r));
        assert_eq!(v.errors.len(), 1, "{:?}", v.errors);
        assert!(v.errors[0].contains("unavailable"), "{:?}", v.errors);
        // The settings themselves are untouched: still AVIF.
        assert_eq!(web_small.settings.encode.format(), Format::Avif);
    }

    #[test]
    fn engine_absent_from_the_registry_is_an_error() {
        let r = registry(
            encodable_formats()
                .into_iter()
                .map(|f| FormatCapability {
                    format: f,
                    decode: Some(side(SupportNote::yes())),
                    encode: Some(side(SupportNote::yes())),
                    unsupported_variants: vec![],
                    encode_gate: None,
                })
                .collect(),
            vec![],
        );
        let v = validate_preset(&crate::builtin::builtin_presets().remove(0), Some(&r));
        assert!(v
            .errors
            .iter()
            .any(|e| e.contains("not present in this build")));
        assert!(v
            .errors
            .iter()
            .any(|e| e.contains("No other codec is substituted")));
    }

    #[test]
    fn gated_encoder_is_an_error() {
        let mut r = full_registry();
        for f in r.formats.iter_mut() {
            if f.format == Format::Avif {
                f.encode_gate = Some("avifenc helper is not bundled for this target".into());
            }
        }
        let v = validate_preset(&crate::builtin::builtin_presets().remove(1), Some(&r));
        assert!(v.errors.iter().any(|e| e.contains("avifenc helper")));
    }

    #[test]
    fn lossless_contract_needs_a_lossless_capable_encoder() {
        let mut r = full_registry();
        for f in r.formats.iter_mut() {
            if f.format == Format::Png {
                f.encode = Some(side(SupportNote::not_in_engine(
                    "OxiPNG was built without 16-bit support",
                )));
            }
        }
        let v = validate_preset(&crate::builtin::builtin_presets().remove(3), Some(&r));
        assert!(
            v.errors
                .iter()
                .any(|e| e.contains("verified lossless output")),
            "{:?}",
            v.errors
        );
    }

    #[test]
    fn lossless_contract_with_lossy_parameters_is_an_error() {
        let mut s = crate::builtin::builtin_presets().remove(1).settings; // AVIF q45
        s.contract = LossContract::DecodedSampleLossless;
        let (errors, _) = validate_settings_against_registry(&s, &full_registry());
        assert!(errors
            .iter()
            .any(|e| e.contains("sample-lossless contract")));
    }

    #[test]
    fn reversible_jpeg_contract_requires_reconstruction_mode() {
        let mut s = crate::builtin::builtin_presets().remove(2).settings; // JXL VarDCT
        s.contract = LossContract::ReversibleJpegStorage;
        let (errors, _) = validate_settings_against_registry(&s, &full_registry());
        assert!(errors
            .iter()
            .any(|e| e.contains("JPEG-reconstruction mode")));
    }

    #[test]
    fn reversible_jpeg_preset_warns_about_eligibility() {
        let (errors, warnings) = validate_settings_against_registry(
            &crate::builtin::builtin_presets().remove(4).settings,
            &full_registry(),
        );
        assert!(errors.is_empty(), "{errors:?}");
        assert!(warnings.iter().any(|w| w.contains("eligible JPEG sources")));
    }

    #[test]
    fn lock_conflicts_are_reported() {
        let mut s = crate::builtin::builtin_presets().remove(0).settings; // JPEG + resize
        s.locks.geometry = true;
        let (errors, _) = validate_settings_against_registry(&s, &full_registry());
        assert!(errors.iter().any(|e| e.contains("request a resize")));

        let mut s = crate::builtin::builtin_presets().remove(1).settings;
        s.locks.samples = true;
        let (errors, _) = validate_settings_against_registry(&s, &full_registry());
        assert!(errors.iter().any(|e| e.contains("sample lock")));
    }

    #[test]
    fn palette_settings_require_imagequant() {
        let mut r = full_registry();
        r.engines.retain(|e| e.id != EngineId::Imagequant);
        let mut s = crate::builtin::builtin_presets().remove(3).settings;
        s.contract = LossContract::VisuallySimilarLossy;
        s.locks = Default::default();
        if let EncodeParams::Png(p) = &mut s.encode {
            p.palette = Some(Default::default());
        }
        let (errors, _) = validate_settings_against_registry(&s, &r);
        assert!(errors.iter().any(|e| e.contains("palette quantiser")));
    }

    #[test]
    fn no_registry_yields_one_honest_error() {
        let v = validate_preset(&crate::builtin::builtin_presets().remove(0), None);
        assert_eq!(v.errors.len(), 1);
        assert!(v.errors[0].contains("could not be checked"));
    }
}
