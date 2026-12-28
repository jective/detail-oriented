//! The export/preview cache key.
//!
//! An artifact may only be reused when **everything that could change a byte of it** is
//! identical. The key is a BLAKE3 digest over a canonical, versioned document containing:
//!
//! 1. the BLAKE3 digest of the whole source file,
//! 2. the canonical JSON of the [`ExportSettings`] (serde field order is stable because
//!    the structs are declared once; `serde_json` writes struct fields in declaration
//!    order),
//! 3. the protection masks and the selected frame,
//! 4. every engine that will run, with the version string it reported **at runtime**,
//! 5. the digests of every ICC profile involved (source, destination, proof).
//!
//! Because the engine versions and the profile digests are inside the key, upgrading the
//! bundled libvips or re-registering a different profile under the same handle
//! invalidates the cache rather than silently reusing a stale artifact.
//!
//! [`verify_identity`] is the check the brief requires *before* a cached artifact is
//! reused: recomputing the key from the current inputs and comparing.

use do_types::format::EngineId;
use do_types::settings::{ExportSettings, ProtectionMasks};

/// Version of the key document. Bumping it invalidates every existing cache entry.
pub const CACHE_KEY_VERSION: u32 = 1;

/// Everything that goes into the key.
#[derive(Debug, Clone)]
pub struct CacheKeyInputs<'a> {
    /// BLAKE3 hex digest of the whole source file.
    pub source_digest: &'a str,
    /// Settings.
    pub settings: &'a ExportSettings,
    /// Masks (they change denoise/sharpen output).
    pub masks: &'a ProtectionMasks,
    /// Selected frame index, when one was chosen.
    pub frame: Option<u32>,
    /// Engines that will run, with runtime versions.
    pub engines: &'a [(EngineId, String)],
    /// Digests of every ICC profile involved, in a stable order.
    pub profile_digests: &'a [String],
}

/// Compute the cache key.
pub fn cache_key(inputs: &CacheKeyInputs<'_>) -> String {
    let mut engines: Vec<String> = inputs
        .engines
        .iter()
        .map(|(id, v)| format!("{id:?}={v}"))
        .collect();
    engines.sort();
    engines.dedup();
    let mut profiles: Vec<String> = inputs.profile_digests.to_vec();
    profiles.sort();
    profiles.dedup();

    let doc = serde_json::json!({
        "version": CACHE_KEY_VERSION,
        "source": inputs.source_digest,
        "settings": inputs.settings,
        "masks": inputs.masks,
        "frame": inputs.frame,
        "engines": engines,
        "profiles": profiles,
    });
    // `to_string` on a serde_json::Value writes object keys in insertion order for the
    // literal above and in sorted order inside `settings` only if the feature is on; the
    // settings themselves are structs, so their field order is their declaration order
    // and is therefore stable for a given schema version.
    let bytes = serde_json::to_vec(&doc).unwrap_or_default();
    blake3::hash(&bytes).to_hex().to_string()
}

/// Confirm that a cached artifact still belongs to these inputs.
pub fn verify_identity(existing_key: &str, inputs: &CacheKeyInputs<'_>) -> bool {
    !existing_key.is_empty() && existing_key == cache_key(inputs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_types::params::{EncodeParams, PngParams};

    fn inputs<'a>(
        digest: &'a str,
        settings: &'a ExportSettings,
        masks: &'a ProtectionMasks,
        engines: &'a [(EngineId, String)],
        profiles: &'a [String],
    ) -> CacheKeyInputs<'a> {
        CacheKeyInputs {
            source_digest: digest,
            settings,
            masks,
            frame: None,
            engines,
            profile_digests: profiles,
        }
    }

    #[test]
    fn identical_inputs_give_identical_keys() {
        let s = ExportSettings::default();
        let m = ProtectionMasks::default();
        let e = vec![(EngineId::Libvips, "8.18.6".to_string())];
        let p = vec!["abc".to_string()];
        let a = cache_key(&inputs("d", &s, &m, &e, &p));
        let b = cache_key(&inputs("d", &s, &m, &e, &p));
        assert_eq!(a, b);
        assert_eq!(a.len(), 64);
    }

    #[test]
    fn every_input_changes_the_key() {
        let s = ExportSettings::default();
        let m = ProtectionMasks::default();
        let e = vec![(EngineId::Libvips, "8.18.6".to_string())];
        let p = vec!["abc".to_string()];
        let base = cache_key(&inputs("d", &s, &m, &e, &p));

        assert_ne!(base, cache_key(&inputs("other", &s, &m, &e, &p)));

        let mut s2 = s.clone();
        s2.encode = EncodeParams::Png(PngParams {
            level: 6,
            ..Default::default()
        });
        assert_ne!(base, cache_key(&inputs("d", &s2, &m, &e, &p)));

        let e2 = vec![(EngineId::Libvips, "8.18.7".to_string())];
        assert_ne!(base, cache_key(&inputs("d", &s, &m, &e2, &p)));

        let p2 = vec!["def".to_string()];
        assert_ne!(base, cache_key(&inputs("d", &s, &m, &e, &p2)));

        let m2 = ProtectionMasks {
            regions: vec![do_types::settings::MaskRegion {
                id: "r".into(),
                name: "r".into(),
                points: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]],
                feather_px: 1.0,
                strength: 1.0,
                enabled: true,
            }],
            invert: false,
        };
        assert_ne!(base, cache_key(&inputs("d", &s, &m2, &e, &p)));

        let mut f = inputs("d", &s, &m, &e, &p);
        f.frame = Some(2);
        assert_ne!(base, cache_key(&f));
    }

    #[test]
    fn engine_order_does_not_matter() {
        let s = ExportSettings::default();
        let m = ProtectionMasks::default();
        let p: Vec<String> = vec![];
        let a = vec![
            (EngineId::Libvips, "1".to_string()),
            (EngineId::Lcms2, "2".to_string()),
        ];
        let b = vec![
            (EngineId::Lcms2, "2".to_string()),
            (EngineId::Libvips, "1".to_string()),
        ];
        assert_eq!(
            cache_key(&inputs("d", &s, &m, &a, &p)),
            cache_key(&inputs("d", &s, &m, &b, &p))
        );
    }

    #[test]
    fn identity_check_rejects_a_stale_key() {
        let s = ExportSettings::default();
        let m = ProtectionMasks::default();
        let e: Vec<(EngineId, String)> = vec![];
        let p: Vec<String> = vec![];
        let i = inputs("d", &s, &m, &e, &p);
        assert!(verify_identity(&cache_key(&i), &i));
        assert!(!verify_identity("not-the-key", &i));
        assert!(!verify_identity("", &i));
    }
}
