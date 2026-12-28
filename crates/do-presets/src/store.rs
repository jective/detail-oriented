//! On-disk preset store: one JSON file per user preset in the app-data directory.
//!
//! Ids come from the frontend, so they are validated before they are ever used to build a
//! file name ([`valid_id`]). Writes go to a temp file in the same directory and are then
//! renamed, so an interrupted save cannot leave a half-written preset behind.

use crate::builtin::{builtin_presets, is_builtin_id};
use crate::migrate::{load_preset_value, LoadedPreset};
use crate::validate::validate_preset;
use do_types::capability::CapabilityRegistry;
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::preset::{Preset, PresetValidation, PRESET_SCHEMA_VERSION};
use std::path::{Path, PathBuf};

/// Sub-directory of the app-data directory holding user presets.
pub const PRESETS_DIR: &str = "presets";

/// True if `id` is safe to use as a file-name stem: 1–64 characters of
/// `A-Z a-z 0-9 _ -`. Anything else (dots, separators, `..`, Unicode) is refused, so an
/// id from the webview can never escape the store directory.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn check_id(id: &str) -> DoResult<()> {
    if valid_id(id) {
        Ok(())
    } else {
        Err(DoError::new(
            ErrorCode::InvalidPersistedData,
            "That preset identifier is not valid",
        )
        .with_detail(format!("rejected preset id {id:?}")))
    }
}

/// Write `value` to `path` through a temp file in the same directory.
pub(crate) fn write_json_atomically<T: serde::Serialize>(path: &Path, value: &T) -> DoResult<()> {
    let dir = path.parent().ok_or_else(|| {
        DoError::new(
            ErrorCode::Io,
            "Cannot write to a path with no parent folder",
        )
    })?;
    std::fs::create_dir_all(dir)?;
    let json = serde_json::to_vec_pretty(value).map_err(DoError::from)?;
    let temp = dir.join(format!(".do-tmp-{}", uuid::Uuid::new_v4().simple()));
    let result = (|| -> DoResult<()> {
        std::fs::write(&temp, &json)?;
        std::fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

pub(crate) fn read_json_value(path: &Path) -> DoResult<serde_json::Value> {
    let bytes = std::fs::read(path).map_err(|e| {
        DoError::new(
            ErrorCode::Io,
            format!("Could not read \"{}\": {e}", path.display()),
        )
    })?;
    serde_json::from_slice(&bytes).map_err(|e| {
        DoError::new(
            ErrorCode::InvalidPersistedData,
            format!("\"{}\" is not valid JSON: {e}", path.display()),
        )
    })
}

/// The user's preset store.
#[derive(Debug, Clone)]
pub struct PresetStore {
    dir: PathBuf,
}

impl PresetStore {
    /// Open (creating if needed) the store at `<app_data>/presets`.
    pub fn open(app_data_dir: &Path) -> DoResult<Self> {
        let dir = app_data_dir.join(PRESETS_DIR);
        std::fs::create_dir_all(&dir).map_err(|e| {
            DoError::new(
                ErrorCode::Io,
                format!("Could not create the presets folder: {e}"),
            )
            .with_detail(dir.display().to_string())
        })?;
        Ok(Self { dir })
    }

    /// Directory holding the preset files.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path_for(&self, id: &str) -> DoResult<PathBuf> {
        check_id(id)?;
        Ok(self.dir.join(format!("{id}.json")))
    }

    /// Built-ins followed by user presets (sorted by name), plus one validation record per
    /// preset. A user preset that fails to parse is reported through its validation record
    /// with the file stem as the id, and is not returned as a `Preset`.
    pub fn list(
        &self,
        registry: Option<&CapabilityRegistry>,
    ) -> (Vec<Preset>, Vec<PresetValidation>) {
        let mut presets = builtin_presets();
        let mut validations: Vec<PresetValidation> = presets
            .iter()
            .map(|p| validate_preset(p, registry))
            .collect();

        let mut user: Vec<(Preset, PresetValidation)> = Vec::new();
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!(dir = %self.dir.display(), error = %e, "presets folder unreadable");
                return (presets, validations);
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            match self.load_file(&path) {
                Ok(loaded) => {
                    let mut v = validate_preset(&loaded.preset, registry);
                    v.warnings.extend(loaded.validation.warnings);
                    v.unknown_settings = loaded.validation.unknown_settings;
                    v.migrated_from = loaded.validation.migrated_from;
                    user.push((loaded.preset, v));
                }
                Err(e) => validations.push(PresetValidation {
                    id: stem,
                    errors: vec![e.message.clone()],
                    warnings: Vec::new(),
                    unknown_settings: Vec::new(),
                    migrated_from: None,
                }),
            }
        }
        user.sort_by_key(|(p, _)| p.name.to_lowercase());
        for (p, v) in user {
            presets.push(p);
            validations.push(v);
        }
        (presets, validations)
    }

    /// Load and migrate one preset file.
    pub fn load_file(&self, path: &Path) -> DoResult<LoadedPreset> {
        let value = read_json_value(path)?;
        load_preset_value(value, &path.display().to_string())
    }

    /// Fetch one preset by id (built-in or user).
    pub fn get(&self, id: &str) -> DoResult<Preset> {
        if let Some(p) = builtin_presets().into_iter().find(|p| p.id == id) {
            return Ok(p);
        }
        let path = self.path_for(id)?;
        Ok(self.load_file(&path)?.preset)
    }

    /// Save a user preset, stamping the schema version and `modified_at`.
    ///
    /// An empty id is filled in with a fresh UUID; a built-in id is refused (the UI offers
    /// "Duplicate" for that). Returns the preset as stored.
    pub fn save(&self, preset: &Preset) -> DoResult<Preset> {
        if preset.builtin || is_builtin_id(&preset.id) {
            return Err(DoError::new(
                ErrorCode::InvalidPersistedData,
                "Built-in presets cannot be changed",
            )
            .with_suggestion("Duplicate the preset and edit the copy."));
        }
        if preset.name.trim().is_empty() {
            return Err(DoError::new(
                ErrorCode::InvalidPersistedData,
                "A preset needs a name",
            ));
        }
        let mut stored = preset.clone();
        if stored.id.is_empty() {
            stored.id = uuid::Uuid::new_v4().to_string();
        }
        check_id(&stored.id)?;
        stored.schema_version = PRESET_SCHEMA_VERSION;
        stored.builtin = false;
        stored.modified_at = crate::now_iso8601();
        let path = self.path_for(&stored.id)?;
        write_json_atomically(&path, &stored)?;
        Ok(stored)
    }

    /// Delete a user preset. Built-ins and unknown ids are refused.
    pub fn delete(&self, id: &str) -> DoResult<()> {
        if is_builtin_id(id) {
            return Err(DoError::new(
                ErrorCode::InvalidPersistedData,
                "Built-in presets cannot be deleted",
            ));
        }
        let path = self.path_for(id)?;
        std::fs::remove_file(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                DoError::new(
                    ErrorCode::InvalidPersistedData,
                    "That preset no longer exists",
                )
            } else {
                DoError::new(ErrorCode::Io, format!("Could not delete the preset: {e}"))
            }
        })
    }

    /// Import a preset from an arbitrary file, storing it under a **new** id so importing
    /// twice never silently overwrites an existing preset.
    pub fn import(&self, path: &Path) -> DoResult<LoadedPreset> {
        let mut loaded = self.load_file(path)?;
        loaded.preset.id = uuid::Uuid::new_v4().to_string();
        loaded.preset.builtin = false;
        let stored = self.save(&loaded.preset)?;
        loaded.validation.id = stored.id.clone();
        loaded.preset = stored;
        Ok(loaded)
    }

    /// Export a preset (built-in or user) to an arbitrary file.
    pub fn export(&self, id: &str, path: &Path) -> DoResult<()> {
        let preset = self.get(id)?;
        write_json_atomically(path, &preset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, PresetStore) {
        let dir = tempfile::tempdir().unwrap();
        let s = PresetStore::open(dir.path()).unwrap();
        (dir, s)
    }

    fn user_preset(name: &str) -> Preset {
        let mut p = builtin_presets().remove(0);
        p.id = String::new();
        p.builtin = false;
        p.name = name.to_string();
        p
    }

    #[test]
    fn ids_are_validated() {
        assert!(valid_id("abc-123_DEF"));
        assert!(!valid_id(""));
        assert!(!valid_id(".."));
        assert!(!valid_id("a/b"));
        assert!(!valid_id("a\\b"));
        assert!(!valid_id("a.json"));
        assert!(!valid_id(&"x".repeat(65)));
    }

    #[test]
    fn traversal_ids_are_refused_before_touching_the_filesystem() {
        let (_d, s) = store();
        for bad in ["../evil", "..", "a/b", "C:\\x", "a.json"] {
            let mut p = user_preset("x");
            p.id = bad.to_string();
            assert_eq!(
                s.save(&p).unwrap_err().code,
                ErrorCode::InvalidPersistedData,
                "{bad}"
            );
            assert_eq!(
                s.delete(bad).unwrap_err().code,
                ErrorCode::InvalidPersistedData,
                "{bad}"
            );
        }
    }

    #[test]
    fn list_returns_the_six_builtins_on_an_empty_store() {
        let (_d, s) = store();
        let (presets, validations) = s.list(None);
        assert_eq!(presets.len(), 6);
        assert_eq!(validations.len(), 6);
        assert!(presets.iter().all(|p| p.builtin));
    }

    #[test]
    fn save_list_get_delete_round_trip() {
        let (_d, s) = store();
        let stored = s.save(&user_preset("My Web")).unwrap();
        assert!(!stored.id.is_empty());
        assert!(!stored.modified_at.starts_with("1970"));

        let (presets, _) = s.list(None);
        assert_eq!(presets.len(), 7);
        assert!(presets.iter().any(|p| p.name == "My Web" && !p.builtin));

        let fetched = s.get(&stored.id).unwrap();
        assert_eq!(fetched.settings, stored.settings);

        s.delete(&stored.id).unwrap();
        assert_eq!(s.list(None).0.len(), 6);
        assert_eq!(
            s.delete(&stored.id).unwrap_err().code,
            ErrorCode::InvalidPersistedData
        );
    }

    #[test]
    fn builtins_cannot_be_saved_or_deleted() {
        let (_d, s) = store();
        let b = builtin_presets().remove(0);
        assert_eq!(
            s.save(&b).unwrap_err().code,
            ErrorCode::InvalidPersistedData
        );
        assert_eq!(
            s.delete(&b.id).unwrap_err().code,
            ErrorCode::InvalidPersistedData
        );
        // …but they can be fetched and duplicated.
        let mut copy = s.get(&b.id).unwrap();
        copy.id = String::new();
        copy.builtin = false;
        copy.name = format!("{} copy", copy.name);
        assert!(s.save(&copy).is_ok());
    }

    #[test]
    fn nameless_presets_are_refused() {
        let (_d, s) = store();
        let mut p = user_preset("  ");
        p.name = "   ".into();
        assert_eq!(
            s.save(&p).unwrap_err().code,
            ErrorCode::InvalidPersistedData
        );
    }

    #[test]
    fn export_then_import_gets_a_new_id_and_keeps_the_settings() {
        let (d, s) = store();
        let original = s.save(&user_preset("Exported")).unwrap();
        let file = d.path().join("exported.json");
        s.export(&original.id, &file).unwrap();

        let imported = s.import(&file).unwrap();
        assert_ne!(imported.preset.id, original.id);
        assert_eq!(imported.preset.settings, original.settings);
        assert_eq!(imported.preset.name, "Exported");
        assert_eq!(s.list(None).0.len(), 8);
    }

    #[test]
    fn a_builtin_can_be_exported_and_reimported_as_a_user_preset() {
        let (d, s) = store();
        let file = d.path().join("b.json");
        s.export(crate::builtin::BUILTIN_IDS[3], &file).unwrap();
        let imported = s.import(&file).unwrap();
        assert!(!imported.preset.builtin);
        assert_eq!(imported.preset.name, "Verified Pixel Lossless");
    }

    #[test]
    fn a_corrupt_file_is_reported_through_a_validation_record_not_a_panic() {
        let (_d, s) = store();
        std::fs::write(s.dir().join("broken.json"), b"{ not json").unwrap();
        let (presets, validations) = s.list(None);
        assert_eq!(presets.len(), 6);
        let rec = validations
            .iter()
            .find(|v| v.id == "broken")
            .expect("a record for the broken file");
        assert_eq!(rec.errors.len(), 1);
    }

    #[test]
    fn unknown_fields_from_a_stored_file_surface_in_the_list() {
        let (_d, s) = store();
        let stored = s.save(&user_preset("Future")).unwrap();
        let path = s.dir().join(format!("{}.json", stored.id));
        let mut v = read_json_value(&path).unwrap();
        v.as_object_mut()
            .unwrap()
            .insert("from_the_future".into(), serde_json::json!(1));
        std::fs::write(&path, serde_json::to_vec_pretty(&v).unwrap()).unwrap();

        let (_, validations) = s.list(None);
        let rec = validations.iter().find(|r| r.id == stored.id).unwrap();
        assert_eq!(
            rec.unknown_settings
                .iter()
                .map(|(k, _)| k.as_str())
                .collect::<Vec<_>>(),
            vec!["from_the_future"]
        );
    }

    #[test]
    fn atomic_write_leaves_no_temp_files() {
        let (d, _s) = store();
        let path = d.path().join("x.json");
        write_json_atomically(&path, &serde_json::json!({"a":1})).unwrap();
        assert!(path.exists());
        let temps: Vec<_> = std::fs::read_dir(d.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".do-tmp-"))
            .collect();
        assert!(temps.is_empty());
    }
}
