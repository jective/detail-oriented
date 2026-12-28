//! Project files: queue references, settings, masks, output choices and comparison state.
//!
//! Projects never embed source images. They record each item's path, size, modification
//! time and BLAKE3 digest, so on reload [`revalidate_project`] can say — before anything
//! is reused — whether each file is unchanged, changed or missing. That check is what
//! makes "resume a job" and "reuse a preview" safe.

use crate::store::{read_json_value, write_json_atomically};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::project::{ItemReloadStatus, Project, ProjectReloadReport, PROJECT_SCHEMA_VERSION};
use serde_json::{Map, Value};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Sub-directory of the app-data directory holding projects saved without a chosen path.
pub const PROJECTS_DIR: &str = "projects";

/// Canonical project file extension.
pub const PROJECT_EXTENSION: &str = "doproj";

type Step = fn(&mut Map<String, Value>) -> Vec<String>;

/// Ordered project migrations, same shape as [`crate::migrate::MIGRATIONS`].
pub const MIGRATIONS: &[(u32, Step)] = &[(0, migrate_0_to_1)];

/// v0 → v1: pre-release projects had no `comparison` block and no `app_version`.
fn migrate_0_to_1(doc: &mut Map<String, Value>) -> Vec<String> {
    let mut notes = Vec::new();
    if !doc.contains_key("comparison") {
        doc.insert(
            "comparison".into(),
            serde_json::to_value(do_types::project::ComparisonState::default())
                .unwrap_or(Value::Null),
        );
        notes.push("added a default \"comparison\" block (absent before schema version 1)".into());
    }
    if !doc.contains_key("app_version") {
        doc.insert("app_version".into(), Value::String("unknown".into()));
        notes.push("recorded the saving app version as \"unknown\"".into());
    }
    notes
}

/// A project as loaded from disk.
#[derive(Debug, Clone)]
pub struct LoadedProject {
    /// The project.
    pub project: Project,
    /// Per-item reload status plus warnings, ready for the frontend.
    pub report: ProjectReloadReport,
    /// Fields the file contained that this build does not understand.
    pub unknown_settings: Vec<(String, String)>,
    /// Version migrated from, if a migration ran.
    pub migrated_from: Option<u32>,
}

/// Save a project to an explicit path (the user picked it through the native dialog).
pub fn save_project(path: &Path, project: &Project) -> DoResult<()> {
    let mut p = project.clone();
    p.schema_version = PROJECT_SCHEMA_VERSION;
    p.saved_at = crate::now_iso8601();
    write_json_atomically(path, &p)
}

/// Load a project from an explicit path, migrating it and revalidating its sources.
pub fn load_project(path: &Path) -> DoResult<LoadedProject> {
    let mut value = read_json_value(path)?;
    let origin = path.display().to_string();
    let doc = value.as_object_mut().ok_or_else(|| {
        DoError::new(
            ErrorCode::InvalidPersistedData,
            "This file does not contain a project",
        )
        .with_detail(format!("{origin}: top level is not a JSON object"))
    })?;

    let from = doc
        .get("schema_version")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u32;
    if from > PROJECT_SCHEMA_VERSION {
        return Err(DoError::new(
            ErrorCode::InvalidPersistedData,
            format!(
                "This project was written by a newer version of the app (schema {from}; this \
                 build understands {PROJECT_SCHEMA_VERSION})"
            ),
        )
        .with_detail(format!("{origin}: schema_version {from}")));
    }

    let mut warnings = Vec::new();
    let mut migrated_from = None;
    let mut version = from;
    while version < PROJECT_SCHEMA_VERSION {
        let Some((_, step)) = MIGRATIONS.iter().find(|(f, _)| *f == version) else {
            return Err(DoError::new(
                ErrorCode::InvalidPersistedData,
                format!("No migration path from project schema version {version}"),
            ));
        };
        warnings.extend(step(doc));
        version += 1;
        migrated_from.get_or_insert(from);
    }
    if migrated_from.is_some() {
        doc.insert(
            "schema_version".into(),
            Value::Number(PROJECT_SCHEMA_VERSION.into()),
        );
        warnings.push(format!(
            "migrated from project schema version {from} to {PROJECT_SCHEMA_VERSION}"
        ));
    }

    let migrated_value = value.clone();
    let project: Project = serde_json::from_value(value).map_err(|e| {
        DoError::new(
            ErrorCode::InvalidPersistedData,
            format!("This project could not be read: {e}"),
        )
        .with_detail(format!("{origin}: {e}"))
    })?;
    let round_trip = serde_json::to_value(&project).map_err(DoError::from)?;
    let unknown_settings = crate::migrate::unknown_fields(&migrated_value, &round_trip);
    if !unknown_settings.is_empty() {
        warnings.push(format!(
            "{} field(s) in this project are not understood by this build and were ignored",
            unknown_settings.len()
        ));
    }

    let mut report = revalidate_project(&project);
    report.warnings.splice(0..0, warnings);

    Ok(LoadedProject {
        project,
        report,
        unknown_settings,
        migrated_from,
    })
}

/// Re-check every recorded source against the file system.
///
/// * size **and** modification time **and** digest match → [`ItemReloadStatus::Unchanged`]
/// * the file exists but any of those differ → [`ItemReloadStatus::Changed`]
/// * the file is gone or unreadable → [`ItemReloadStatus::Missing`]
///
/// The digest is only computed when the cheap checks already match, so an unchanged
/// project of 10,000 files does not re-hash gigabytes: a differing size or mtime is
/// already enough to answer `Changed`.
pub fn revalidate_project(project: &Project) -> ProjectReloadReport {
    let mut items = Vec::with_capacity(project.items.len());
    let mut warnings = Vec::new();
    let mut changed = 0usize;
    let mut missing = 0usize;
    for item in &project.items {
        let path = Path::new(&item.path);
        let status = match std::fs::metadata(path) {
            Err(_) => ItemReloadStatus::Missing,
            Ok(md) => {
                let size = md.len();
                let mtime_ms = md
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as u64);
                if size != item.size || mtime_ms != Some(item.mtime_ms) {
                    ItemReloadStatus::Changed
                } else {
                    match hash_file(path) {
                        Ok(d) if d == item.digest => ItemReloadStatus::Unchanged,
                        Ok(_) => ItemReloadStatus::Changed,
                        Err(_) => ItemReloadStatus::Missing,
                    }
                }
            }
        };
        match status {
            ItemReloadStatus::Changed => changed += 1,
            ItemReloadStatus::Missing => missing += 1,
            ItemReloadStatus::Unchanged => {}
        }
        items.push((item.id.clone(), status));
    }
    if changed > 0 {
        warnings.push(format!(
            "{changed} file(s) changed since the project was saved; their previews and any \
             journal entries for them cannot be reused."
        ));
    }
    if missing > 0 {
        warnings.push(format!(
            "{missing} file(s) are missing and were left out of the queue."
        ));
    }
    ProjectReloadReport { items, warnings }
}

/// BLAKE3 hex digest of a file.
pub fn hash_file(path: &Path) -> DoResult<String> {
    let mut f = std::fs::File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// Store for projects saved into the app-data directory (the "recent projects" list).
#[derive(Debug, Clone)]
pub struct ProjectStore {
    dir: PathBuf,
}

impl ProjectStore {
    /// Open (creating if needed) `<app_data>/projects`.
    pub fn open(app_data_dir: &Path) -> DoResult<Self> {
        let dir = app_data_dir.join(PROJECTS_DIR);
        std::fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    /// Directory holding the project files.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Project files in the store, newest first by modification time.
    pub fn list(&self) -> Vec<PathBuf> {
        let mut v: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some(PROJECT_EXTENSION))
            .filter_map(|e| {
                let t = e.metadata().ok()?.modified().ok()?;
                Some((t, e.path()))
            })
            .collect();
        // Newest first.
        v.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
        v.into_iter().map(|(_, p)| p).collect()
    }

    /// Save into the store under a sanitised file name derived from the project name.
    pub fn save(&self, project: &Project) -> DoResult<PathBuf> {
        let stem: String = project
            .name
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let stem = stem.trim();
        let stem = if stem.is_empty() { "project" } else { stem };
        let path = self.dir.join(format!("{stem}.{PROJECT_EXTENSION}"));
        save_project(&path, project)?;
        Ok(path)
    }

    /// Delete a project file from the store. Paths outside the store are refused.
    pub fn delete(&self, path: &Path) -> DoResult<()> {
        let canon_dir = std::fs::canonicalize(&self.dir)?;
        let canon = std::fs::canonicalize(path)?;
        if !canon.starts_with(&canon_dir) {
            return Err(DoError::new(
                ErrorCode::Unauthorized,
                "That project is not in the application's project folder",
            ));
        }
        std::fs::remove_file(&canon)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_types::project::ProjectItem;
    use do_types::settings::ExportSettings;

    fn project_with(items: Vec<ProjectItem>) -> Project {
        Project {
            schema_version: PROJECT_SCHEMA_VERSION,
            name: "Test Project".into(),
            items,
            default_settings: ExportSettings::default(),
            output: Default::default(),
            comparison: Default::default(),
            saved_at: crate::now_iso8601(),
            app_version: "0.1.0".into(),
        }
    }

    fn item_for(path: &Path, id: &str) -> ProjectItem {
        let md = std::fs::metadata(path).unwrap();
        ProjectItem {
            id: id.into(),
            path: path.display().to_string(),
            size: md.len(),
            mtime_ms: md
                .modified()
                .unwrap()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64,
            digest: hash_file(path).unwrap(),
            settings: None,
            masks: Default::default(),
            preview_frame: 0,
        }
    }

    #[test]
    fn save_and_load_round_trip() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("a.png");
        std::fs::write(&src, b"pixels").unwrap();
        let p = project_with(vec![item_for(&src, "i1")]);
        let file = d.path().join("p.doproj");
        save_project(&file, &p).unwrap();

        let loaded = load_project(&file).unwrap();
        assert_eq!(loaded.project.name, "Test Project");
        assert_eq!(loaded.migrated_from, None);
        assert!(loaded.unknown_settings.is_empty());
        assert_eq!(
            loaded.report.items,
            vec![("i1".into(), ItemReloadStatus::Unchanged)]
        );
        assert!(
            loaded.report.warnings.is_empty(),
            "{:?}",
            loaded.report.warnings
        );
    }

    #[test]
    fn changed_and_missing_sources_are_identified_before_reuse() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a.png");
        let b = d.path().join("b.png");
        std::fs::write(&a, b"aaaa").unwrap();
        std::fs::write(&b, b"bbbb").unwrap();
        let p = project_with(vec![item_for(&a, "i1"), item_for(&b, "i2")]);

        std::fs::write(&a, b"aaaaaaaaaa").unwrap(); // size differs
        std::fs::remove_file(&b).unwrap();

        let r = revalidate_project(&p);
        assert_eq!(r.items[0], ("i1".into(), ItemReloadStatus::Changed));
        assert_eq!(r.items[1], ("i2".into(), ItemReloadStatus::Missing));
        assert_eq!(r.warnings.len(), 2);
        assert!(r.warnings[0].contains("changed since the project was saved"));
        assert!(r.warnings[1].contains("missing"));
    }

    #[test]
    fn same_size_and_mtime_but_different_bytes_is_changed() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a.png");
        std::fs::write(&a, b"aaaa").unwrap();
        let mut item = item_for(&a, "i1");
        item.digest = "0".repeat(64); // pretend it hashed differently when saved
        let r = revalidate_project(&project_with(vec![item]));
        assert_eq!(r.items[0].1, ItemReloadStatus::Changed);
    }

    #[test]
    fn migrates_a_version_0_project() {
        let d = tempfile::tempdir().unwrap();
        let p = project_with(vec![]);
        let file = d.path().join("p.doproj");
        save_project(&file, &p).unwrap();
        let mut v = read_json_value(&file).unwrap();
        let o = v.as_object_mut().unwrap();
        o.remove("schema_version");
        o.remove("comparison");
        o.remove("app_version");
        std::fs::write(&file, serde_json::to_vec_pretty(&v).unwrap()).unwrap();

        let loaded = load_project(&file).unwrap();
        assert_eq!(loaded.migrated_from, Some(0));
        assert_eq!(loaded.project.app_version, "unknown");
        assert!(loaded
            .report
            .warnings
            .iter()
            .any(|w| w.contains("migrated from project schema version 0")));
    }

    #[test]
    fn unknown_project_fields_are_reported() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("p.doproj");
        save_project(&file, &project_with(vec![])).unwrap();
        let mut v = read_json_value(&file).unwrap();
        v.as_object_mut()
            .unwrap()
            .insert("lightbox".into(), serde_json::json!({ "grid": 4 }));
        std::fs::write(&file, serde_json::to_vec_pretty(&v).unwrap()).unwrap();
        let loaded = load_project(&file).unwrap();
        assert_eq!(
            loaded
                .unknown_settings
                .iter()
                .map(|(k, _)| k.as_str())
                .collect::<Vec<_>>(),
            vec!["lightbox"]
        );
    }

    #[test]
    fn newer_project_schema_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("p.doproj");
        save_project(&file, &project_with(vec![])).unwrap();
        let mut v = read_json_value(&file).unwrap();
        v.as_object_mut()
            .unwrap()
            .insert("schema_version".into(), serde_json::json!(99));
        std::fs::write(&file, serde_json::to_vec_pretty(&v).unwrap()).unwrap();
        assert_eq!(
            load_project(&file).unwrap_err().code,
            ErrorCode::InvalidPersistedData
        );
    }

    #[test]
    fn project_store_lists_saves_and_refuses_outside_deletes() {
        let d = tempfile::tempdir().unwrap();
        let s = ProjectStore::open(d.path()).unwrap();
        assert!(s.list().is_empty());
        let path = s.save(&project_with(vec![])).unwrap();
        assert_eq!(s.list(), vec![path.clone()]);
        assert_eq!(
            path.file_name().unwrap().to_string_lossy(),
            "Test Project.doproj"
        );

        let outside = d.path().join("elsewhere.doproj");
        std::fs::write(&outside, b"{}").unwrap();
        assert_eq!(
            s.delete(&outside).unwrap_err().code,
            ErrorCode::Unauthorized
        );
        s.delete(&path).unwrap();
        assert!(s.list().is_empty());
    }

    #[test]
    fn project_names_with_separators_are_sanitised_into_the_store() {
        let d = tempfile::tempdir().unwrap();
        let s = ProjectStore::open(d.path()).unwrap();
        let mut p = project_with(vec![]);
        p.name = "../../etc/passwd".into();
        let path = s.save(&p).unwrap();
        assert_eq!(path.parent().unwrap(), s.dir());
        assert_eq!(
            path.file_name().unwrap().to_string_lossy(),
            "______etc_passwd.doproj"
        );
    }
}
