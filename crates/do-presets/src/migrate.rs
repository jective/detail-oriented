//! Schema migration and unknown-field reporting.
//!
//! Both are done on `serde_json::Value` *before* and *after* deserialisation:
//!
//! * **Migration**: [`MIGRATIONS`] is an ordered table of `(from_version, step)`. A file
//!   declaring an older `schema_version` has every applicable step applied in order,
//!   after which the version is stamped to the current one. A file declaring a *newer*
//!   version is not guessed at — it is rejected with `InvalidPersistedData`.
//! * **Unknown fields**: after the value deserialises into the typed struct, the struct is
//!   serialised back to a `Value` and the two are diffed. Anything the original had that
//!   the round-trip does not is a field this build does not understand. Reporting is
//!   better than `deny_unknown_fields` here: a preset written by a newer build stays
//!   usable, with a visible warning about the parts that were ignored.

use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::preset::{Preset, PresetValidation, PRESET_SCHEMA_VERSION};
use serde_json::{Map, Value};

/// One migration step: mutate the raw JSON in place, returning human-readable notes.
type Step = fn(&mut Map<String, Value>) -> Vec<String>;

/// Ordered migration table. `(from, step)` means "this step upgrades a document whose
/// `schema_version` is `from` to `from + 1`".
///
/// Version 1 is the first released schema, so the only step is the pre-release one that
/// stamps a version onto documents that never had one. New entries are appended here (and
/// `PRESET_SCHEMA_VERSION` bumped in `do-types`) whenever the shape changes.
pub const MIGRATIONS: &[(u32, Step)] = &[(0, migrate_0_to_1)];

/// v0 → v1: pre-release preset files had no `schema_version` and no `builtin` flag.
fn migrate_0_to_1(doc: &mut Map<String, Value>) -> Vec<String> {
    let mut notes = Vec::new();
    if !doc.contains_key("builtin") {
        doc.insert("builtin".into(), Value::Bool(false));
        notes.push("added \"builtin\": false (absent before schema version 1)".into());
    }
    if !doc.contains_key("description") {
        doc.insert("description".into(), Value::String(String::new()));
        notes.push("added an empty \"description\" (absent before schema version 1)".into());
    }
    notes
}

/// A preset as loaded from disk, together with everything noticed on the way in.
#[derive(Debug, Clone)]
pub struct LoadedPreset {
    /// The preset.
    pub preset: Preset,
    /// Validation record: warnings, unknown settings and the version migrated from.
    pub validation: PresetValidation,
}

/// Declared `schema_version`, defaulting to 0 when the key is missing.
fn declared_version(doc: &Map<String, Value>) -> u32 {
    doc.get("schema_version")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u32
}

/// Parse a preset document: migrate it, deserialise it, and report unknown fields.
///
/// `origin` appears in error details ("presets/abc.json", "imported file").
pub fn load_preset_value(mut value: Value, origin: &str) -> DoResult<LoadedPreset> {
    let doc = value.as_object_mut().ok_or_else(|| {
        DoError::new(
            ErrorCode::InvalidPersistedData,
            "This file does not contain a preset",
        )
        .with_detail(format!("{origin}: top level is not a JSON object"))
    })?;

    let from = declared_version(doc);
    if from > PRESET_SCHEMA_VERSION {
        return Err(DoError::new(
            ErrorCode::InvalidPersistedData,
            format!(
                "This preset was written by a newer version of the app (schema {from}; this \
                 build understands {PRESET_SCHEMA_VERSION})"
            ),
        )
        .with_detail(format!("{origin}: schema_version {from}"))
        .with_suggestion(
            "Update DetailOriented Pro, or re-export the preset from the version that created it.",
        ));
    }

    let mut warnings = Vec::new();
    let mut applied_from = None;
    let mut version = from;
    while version < PRESET_SCHEMA_VERSION {
        let Some((_, step)) = MIGRATIONS.iter().find(|(f, _)| *f == version) else {
            return Err(DoError::new(
                ErrorCode::InvalidPersistedData,
                format!("No migration path from preset schema version {version}"),
            )
            .with_detail(format!("{origin}: missing migration step for {version}")));
        };
        warnings.extend(step(doc));
        version += 1;
        applied_from.get_or_insert(from);
    }
    if applied_from.is_some() {
        doc.insert(
            "schema_version".into(),
            Value::Number(PRESET_SCHEMA_VERSION.into()),
        );
        warnings.push(format!(
            "migrated from preset schema version {from} to {PRESET_SCHEMA_VERSION}"
        ));
    }

    let migrated_value = value.clone();
    let preset: Preset = serde_json::from_value(value).map_err(|e| {
        DoError::new(
            ErrorCode::InvalidPersistedData,
            format!("This preset could not be read: {e}"),
        )
        .with_detail(format!("{origin}: {e}"))
    })?;

    let round_trip = serde_json::to_value(&preset).map_err(DoError::from)?;
    let unknown = unknown_fields(&migrated_value, &round_trip);
    if !unknown.is_empty() {
        warnings.push(format!(
            "{} setting(s) in this preset are not understood by this build and were ignored",
            unknown.len()
        ));
    }

    Ok(LoadedPreset {
        validation: PresetValidation {
            id: preset.id.clone(),
            errors: Vec::new(),
            warnings,
            unknown_settings: unknown,
            migrated_from: applied_from,
        },
        preset,
    })
}

/// Fields present in `original` but absent from `round_trip`, as `(json path, value)`.
///
/// `null` values in the original are ignored: an explicit `null` for an `Option` field
/// deserialises to `None` and is then omitted by `skip_serializing_if`, which is a
/// faithful round-trip rather than a lost setting.
pub fn unknown_fields(original: &Value, round_trip: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    diff(original, round_trip, "", &mut out);
    out.sort();
    out
}

fn diff(orig: &Value, rt: &Value, path: &str, out: &mut Vec<(String, String)>) {
    match (orig, rt) {
        (Value::Object(o), Value::Object(r)) => {
            for (k, v) in o {
                if v.is_null() {
                    continue;
                }
                let child = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                match r.get(k) {
                    Some(rv) => diff(v, rv, &child, out),
                    None => out.push((child, compact(v))),
                }
            }
        }
        (Value::Array(o), Value::Array(r)) => {
            for (i, v) in o.iter().enumerate() {
                let child = format!("{path}[{i}]");
                match r.get(i) {
                    Some(rv) => diff(v, rv, &child, out),
                    None => out.push((child, compact(v))),
                }
            }
        }
        // Scalars and shape changes are not "unknown fields"; a value that changed shape
        // means the enum/tag differs, which serde already reported as an error, and a
        // scalar that differs means a default was applied (reported as a migration note).
        _ => {}
    }
}

fn compact(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "<unserialisable>".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn current_doc() -> Value {
        let p = crate::builtin::builtin_presets().remove(0);
        let mut v = serde_json::to_value(&p).unwrap();
        v.as_object_mut()
            .unwrap()
            .insert("id".into(), json!("user-1"));
        v.as_object_mut()
            .unwrap()
            .insert("builtin".into(), json!(false));
        v
    }

    #[test]
    fn round_trips_a_current_document_with_nothing_reported() {
        let loaded = load_preset_value(current_doc(), "test").unwrap();
        assert_eq!(loaded.validation.migrated_from, None);
        assert!(
            loaded.validation.warnings.is_empty(),
            "{:?}",
            loaded.validation.warnings
        );
        assert!(loaded.validation.unknown_settings.is_empty());
        assert_eq!(loaded.preset.id, "user-1");
    }

    #[test]
    fn migrates_a_version_0_document_and_reports_it() {
        let mut v = current_doc();
        let o = v.as_object_mut().unwrap();
        o.remove("schema_version");
        o.remove("builtin");
        o.remove("description");
        let loaded = load_preset_value(v, "test").unwrap();
        assert_eq!(loaded.validation.migrated_from, Some(0));
        assert_eq!(loaded.preset.schema_version, PRESET_SCHEMA_VERSION);
        assert!(!loaded.preset.builtin);
        assert!(loaded
            .validation
            .warnings
            .iter()
            .any(|w| w.contains("migrated from preset schema version 0")));
        assert!(loaded
            .validation
            .warnings
            .iter()
            .any(|w| w.contains("\"builtin\": false")));
    }

    #[test]
    fn reports_unknown_fields_without_failing() {
        let mut v = current_doc();
        let o = v.as_object_mut().unwrap();
        o.insert("future_flag".into(), json!(true));
        o.get_mut("settings")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("quantum_dithering".into(), json!({ "amount": 3 }));
        let loaded = load_preset_value(v, "test").unwrap();
        let keys: Vec<&str> = loaded
            .validation
            .unknown_settings
            .iter()
            .map(|(k, _)| k.as_str())
            .collect();
        assert!(keys.contains(&"future_flag"), "{keys:?}");
        assert!(keys.contains(&"settings.quantum_dithering"), "{keys:?}");
        assert_eq!(loaded.validation.unknown_settings.len(), 2);
        assert!(loaded
            .validation
            .warnings
            .iter()
            .any(|w| w.contains("not understood by this build")));
    }

    #[test]
    fn explicit_nulls_for_optional_fields_are_not_unknown() {
        let mut v = current_doc();
        v.as_object_mut()
            .unwrap()
            .get_mut("settings")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("flatten_rgb".into(), Value::Null);
        let loaded = load_preset_value(v, "test").unwrap();
        assert!(
            loaded.validation.unknown_settings.is_empty(),
            "{:?}",
            loaded.validation.unknown_settings
        );
    }

    #[test]
    fn rejects_a_newer_schema_version() {
        let mut v = current_doc();
        v.as_object_mut()
            .unwrap()
            .insert("schema_version".into(), json!(PRESET_SCHEMA_VERSION + 7));
        let e = load_preset_value(v, "test").unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidPersistedData);
        assert!(e.message.contains("newer version"));
    }

    #[test]
    fn rejects_a_non_object_document() {
        let e = load_preset_value(json!([1, 2, 3]), "test").unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidPersistedData);
    }

    #[test]
    fn rejects_a_structurally_broken_document() {
        let mut v = current_doc();
        v.as_object_mut()
            .unwrap()
            .insert("settings".into(), json!("not an object"));
        let e = load_preset_value(v, "test").unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidPersistedData);
    }

    #[test]
    fn unknown_fields_walks_arrays() {
        let orig = json!({ "a": [ { "x": 1, "y": 2 } ] });
        let rt = json!({ "a": [ { "x": 1 } ] });
        assert_eq!(
            unknown_fields(&orig, &rt),
            vec![("a[0].y".to_string(), "2".to_string())]
        );
    }
}
