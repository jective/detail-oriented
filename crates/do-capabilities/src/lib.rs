//! Runtime capability registry.
//!
//! Everything in the snapshot this crate produces is **probed**, never assumed:
//!
//! * engine versions come from the engine itself — `WebPGetEncoderVersion()`,
//!   `JxlDecoderVersion()`, `vips_version()`, `cjxl --version`, `heif-enc --version`, the
//!   compiled-in crate versions for the pure-Rust codecs;
//! * whether an engine is present at all is decided by loading it or by looking for the
//!   helper executable in this installation, and the failure reason is carried through
//!   verbatim;
//! * whether a format can be decoded or encoded is decided by asking
//!   [`do_codecs::registry`] which adapters this build actually has, and by asking libvips
//!   `has_operation` for the operations it would need;
//! * a capability that exists in code but cannot run here is reported as
//!   [`Support::Gated`] with the **named constraint** (which helper is missing, which
//!   library feature was compiled out), not silently downgraded and not silently claimed.
//!
//! The one thing this crate states from documentation rather than from a probe is the
//! *shape* of a contract — that PNG can hold 16-bit samples, that GIF has a 256-colour
//! palette and one-bit transparency. Those are properties of the file formats, they are
//! cited with the engine that implements them, and each one is exercised by a test in
//! `do-codecs`. Whether this build can actually do them is still a probe.

#![warn(missing_docs)]
#![forbid(unsafe_code)]

use do_codecs::context::CodecContext;
use do_types::capability::{CapabilityRegistry, FormatCapability, ParameterSpec, SupportNote};
use do_types::format::{EngineId, Format};
use std::collections::BTreeMap;

mod contracts;
mod engines;
pub mod matrix;
mod parameters;

pub use contracts::format_capability;
pub use engines::{probe_engine, probe_engines};
pub use parameters::parameter_specs;

/// Build the full snapshot for this installation.
///
/// Runs every engine probe once. Cheap enough for start-up (a handful of `--version`
/// helper launches and one libvips load), and the result is meant to be cached by the
/// caller for the process lifetime.
pub fn probe(ctx: &CodecContext) -> CapabilityRegistry {
    let engines = probe_engines(ctx);
    let available: Vec<EngineId> = engines
        .iter()
        .filter(|e| e.available)
        .map(|e| e.id)
        .collect();

    let formats: Vec<FormatCapability> = Format::ALL
        .iter()
        .filter_map(|f| format_capability(ctx, *f, &available))
        .collect();

    let mut parameters: BTreeMap<String, Vec<ParameterSpec>> = BTreeMap::new();
    for f in Format::ALL {
        let specs = parameter_specs(f, &available);
        if !specs.is_empty() {
            parameters.insert(format_key(f), specs);
        }
    }

    CapabilityRegistry {
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        target: target_triple(),
        engines,
        formats,
        parameters,
        limits: ctx.limits.clone(),
        // The instant this probe ran, in UTC, to the second and with a `Z` suffix — the
        // same shape every other timestamp this project writes uses
        // (`do_presets::now`, `do_scheduler::report`). `to_rfc3339()`'s default emits a
        // nine-digit fraction and a `+00:00` offset, which is the same instant but is
        // harder to read next to the sentence that quotes it.
        probed_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    }
}

/// The serde name of a format, which is the key used in
/// [`CapabilityRegistry::parameters`].
pub fn format_key(f: Format) -> String {
    serde_json::to_value(f)
        .ok()
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_else(|| format!("{f:?}").to_lowercase())
}

/// Target triple of this worker binary, as recorded by the build.
fn target_triple() -> String {
    // `std::env::consts` is what is actually available at runtime; the triple is
    // reconstructed from it rather than baked in by a build script, so it can never
    // disagree with the binary that is running.
    format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS)
}

/// Shorthand used by the contract tables.
pub(crate) fn note_gated(what: impl Into<String>) -> SupportNote {
    SupportNote::gated(what)
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_codecs::registry;
    use do_types::capability::Support;

    fn ctx() -> CodecContext {
        CodecContext::discover().expect("DO_NATIVE_DIR is set by .cargo/config.toml")
    }

    #[test]
    fn the_snapshot_describes_this_installation_not_a_wish_list() {
        let reg = probe(&ctx());
        assert!(!reg.engines.is_empty());
        assert!(!reg.formats.is_empty());
        assert!(!reg.probed_at.is_empty());

        // Every engine reported as unavailable must say why, and every available engine
        // must carry a version it got from the engine itself.
        for e in &reg.engines {
            if e.available {
                assert!(
                    !e.version.is_empty() && e.version != "unknown",
                    "{:?} is available but has no probed version",
                    e.id
                );
            } else {
                assert!(
                    e.unavailable_reason.is_some(),
                    "{:?} is unavailable without a reason",
                    e.id
                );
            }
        }
    }

    #[test]
    fn a_format_is_only_encodable_if_an_encoder_really_exists() {
        let c = ctx();
        let reg = probe(&c);
        for cap in &reg.formats {
            let engines = registry::encode_engines(&c, cap.format);
            assert_eq!(
                cap.encode.is_some(),
                !engines.is_empty(),
                "{:?}: encode contract and adapter list disagree",
                cap.format
            );
            let decoders = registry::decode_engines(&c, cap.format);
            assert_eq!(
                cap.decode.is_some(),
                !decoders.is_empty(),
                "{:?}: decode contract and adapter list disagree",
                cap.format
            );
        }
    }

    #[test]
    fn gated_entries_name_their_constraint() {
        let reg = probe(&ctx());
        for cap in &reg.formats {
            if let Some(gate) = &cap.encode_gate {
                assert!(
                    gate.len() > 20,
                    "{:?} is gated with a uselessly vague reason: {gate}",
                    cap.format
                );
            }
            for side in [cap.decode.as_ref(), cap.encode.as_ref()]
                .into_iter()
                .flatten()
            {
                for n in [
                    &side.alpha,
                    &side.animation,
                    &side.pages,
                    &side.layers,
                    &side.lossless,
                    &side.icc,
                    &side.hdr,
                    &side.premultiplied_alpha,
                ] {
                    if n.support == Support::Gated {
                        assert!(n.note.is_some(), "{:?}: gated without a note", cap.format);
                    }
                }
            }
        }
    }

    #[test]
    fn every_parameter_spec_names_the_engine_field_it_maps_to() {
        let reg = probe(&ctx());
        for (format, specs) in &reg.parameters {
            for s in specs {
                assert!(!s.maps_to.is_empty(), "{format}/{}: no mapping", s.key);
                assert!(!s.effect.is_empty(), "{format}/{}: no effect", s.key);
                assert!(!s.engines.is_empty(), "{format}/{}: no engine", s.key);
                if let Some(r) = &s.range {
                    assert!(
                        r.min <= r.default && r.default <= r.max,
                        "{format}/{}",
                        s.key
                    );
                    assert!(r.step > 0.0, "{format}/{}", s.key);
                }
            }
        }
    }

    /// Which helper executable each helper-backed engine needs.
    ///
    /// Kept next to the test that uses it so the list cannot silently disagree with
    /// `engines.rs`; the test below asserts each engine is available exactly when its
    /// files are on disk.
    const HELPER_ENGINES: &[(EngineId, &[&str])] = &[
        (EngineId::Jpegli, &["cjpegli", "djpegli"]),
        (EngineId::LibavifTools, &["avifenc", "avifdec"]),
        (EngineId::LibheifHelper, &["heif-enc", "heif-dec"]),
    ];

    #[test]
    fn helper_engine_availability_is_read_off_the_disk() {
        let c = ctx();
        let reg = probe(&c);
        for (id, stems) in HELPER_ENGINES {
            let on_disk = stems.iter().all(|s| c.helper(s).is_some());
            let e = reg
                .engines
                .iter()
                .find(|e| e.id == *id)
                .unwrap_or_else(|| panic!("{id:?} is not in the probed registry"));
            assert_eq!(
                e.available,
                on_disk,
                "{id:?}: registry says available={} but {} on disk",
                e.available,
                if on_disk {
                    "the helpers are"
                } else {
                    "they are not"
                }
            );
            if on_disk {
                assert!(!e.version.is_empty(), "{id:?} has no identity");
                let path = e.path.as_deref().unwrap_or_default();
                assert!(
                    std::path::Path::new(path).is_file(),
                    "{id:?} names a path that is not a file: {path}"
                );
            }
        }
    }

    #[test]
    fn pointing_the_registry_at_a_directory_without_the_helpers_flips_available() {
        // The same probe against a bundle directory that exists but contains none of the
        // helpers. This is the negative half of the test above: it proves availability is
        // a filesystem answer and not a constant, without deleting anything from the real
        // installation.
        //
        // libvips is deliberately *not* asserted here: it is a process-wide singleton
        // (`Vips::load` returns the already-loaded instance whatever path it is handed),
        // so a second context cannot unload it. Only the helper-process engines and the
        // formats that depend on them can flip.
        let empty = tempfile::tempdir().expect("a temporary directory");
        let bare = CodecContext::new(empty.path());
        let reg = probe(&bare);

        for (id, stems) in HELPER_ENGINES {
            let e = reg
                .engines
                .iter()
                .find(|e| e.id == *id)
                .unwrap_or_else(|| panic!("{id:?} is not in the probed registry"));
            assert!(
                !e.available,
                "{id:?} claims to be available with no helper in {}",
                empty.path().display()
            );
            let why = e
                .unavailable_reason
                .as_deref()
                .unwrap_or_else(|| panic!("{id:?} is unavailable without a reason"));
            assert!(
                stems.iter().any(|s| why.contains(s)),
                "{id:?}: the reason names none of {stems:?}: {why}"
            );
        }

        // A format whose only encoder is a helper must lose its encode contract and say
        // which helper is missing in `encode_gate`. The entry itself must survive: a
        // format that silently disappears leaves the user with no explanation.
        for f in [Format::Avif, Format::Heif] {
            let cap = reg
                .formats
                .iter()
                .find(|c| c.format == f)
                .unwrap_or_else(|| panic!("{f:?} vanished from the registry entirely"));
            assert!(
                cap.encode.is_none(),
                "{f:?} advertises an encoder with no helper present"
            );
            let gate = cap
                .encode_gate
                .as_deref()
                .unwrap_or_else(|| panic!("{f:?} cannot be encoded and no gate says why"));
            assert!(
                gate.contains("helper"),
                "{f:?}: the gate does not name the constraint: {gate}"
            );
        }
        // AVIF keeps its *decode* side, because the adapter really falls back to libvips
        // `heifload`; HEIF loses both, because nothing else in this build reads HEVC.
        let avif = reg
            .formats
            .iter()
            .find(|c| c.format == Format::Avif)
            .unwrap();
        assert!(
            avif.decode.is_some(),
            "the libvips heifload fallback should still read AVIF"
        );
        assert_eq!(
            avif.decode.as_ref().unwrap().engines,
            vec![EngineId::Libvips],
            "the fallback must be attributed to the engine that would actually run"
        );
        let heif = reg
            .formats
            .iter()
            .find(|c| c.format == Format::Heif)
            .unwrap();
        assert!(
            heif.decode.is_none(),
            "nothing in this build decodes HEVC without the helper"
        );

        // And the real installation must still say the opposite, so this test cannot pass
        // by the bundle being broken everywhere.
        let real = probe(&ctx());
        for f in [Format::Avif, Format::Heif] {
            let cap = real.formats.iter().find(|c| c.format == f).unwrap();
            assert!(
                cap.encode.is_some() && cap.encode_gate.is_none(),
                "{f:?} is not encodable in the real installation, so the flip proves nothing"
            );
        }
    }

    #[test]
    fn heic_and_jpegli_are_available_with_their_engine_information() {
        // Both were gated capabilities until workstream E built the helpers. This asserts
        // the registry now reports them as real, with the engine detail behind them —
        // and fails loudly if a future bundle drops them, rather than quietly returning
        // to "gated".
        let c = ctx();
        let reg = probe(&c);
        for (id, stems) in [
            (EngineId::LibheifHelper, &["heif-enc", "heif-dec"][..]),
            (EngineId::Jpegli, &["cjpegli", "djpegli"][..]),
        ] {
            if !stems.iter().all(|s| c.helper(s).is_some()) {
                panic!(
                    "{id:?}: the helpers are not in {} — build them with \
                     scripts/native/build-all.ps1",
                    c.native_bin_dir.display()
                );
            }
            let e = reg.engines.iter().find(|e| e.id == id).unwrap();
            assert!(e.available, "{id:?}: {e:?}");
            assert!(!e.version.is_empty(), "{id:?} has no identity string");
        }
        // HEIC encode and decode, and Jpegli as a JPEG engine.
        let heif = reg
            .formats
            .iter()
            .find(|c| c.format == Format::Heif)
            .expect("HEIF is missing from the registry");
        assert!(heif.encode.is_some() && heif.decode.is_some());
        assert!(heif.encode_gate.is_none(), "{:?}", heif.encode_gate);
        let jpeg = reg
            .formats
            .iter()
            .find(|c| c.format == Format::Jpeg)
            .expect("JPEG is missing from the registry");
        assert!(
            jpeg.encode
                .as_ref()
                .unwrap()
                .engines
                .contains(&EngineId::Jpegli),
            "Jpegli is not listed as a JPEG encoder: {:?}",
            jpeg.encode.as_ref().unwrap().engines
        );
    }

    #[test]
    fn every_decode_contract_states_its_pixel_models_and_precisions() {
        let reg = probe(&ctx());
        for cap in &reg.formats {
            if let Some(d) = &cap.decode {
                assert!(
                    !d.pixel_models.is_empty(),
                    "{:?}: decode contract has no pixel models",
                    cap.format
                );
                assert!(
                    !d.precisions.is_empty(),
                    "{:?}: decode contract has no precisions",
                    cap.format
                );
                assert!(!d.engines.is_empty(), "{:?}", cap.format);
            }
        }
    }

    #[test]
    fn the_serde_key_matches_do_types() {
        assert_eq!(format_key(Format::Jpeg), "jpeg");
        assert_eq!(format_key(Format::CameraRaw), "camera_raw");
    }
}
