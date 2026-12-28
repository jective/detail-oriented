//! Presets, projects, ICC profiles and revealing a file in the OS file manager.

use crate::state::AppState;
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::preset::{Preset, PresetValidation};
use do_types::project::{Project, ProjectReloadReport};
use serde::Serialize;
use std::path::PathBuf;
use tauri::State;
use tauri_plugin_dialog::DialogExt;

/// The preset library plus the validation of each entry against this build's capabilities.
#[derive(Debug, Clone, Serialize)]
pub struct PresetLibrary {
    /// Built-in and user presets.
    pub presets: Vec<Preset>,
    /// One validation per preset, in the same order.
    pub validations: Vec<PresetValidation>,
}

/// An imported preset and what validation made of it.
#[derive(Debug, Clone, Serialize)]
pub struct ImportedPreset {
    /// The preset as loaded (after migration).
    pub preset: Preset,
    /// What this build can and cannot honour in it.
    pub validation: PresetValidation,
}

/// A loaded project plus what revalidating its sources found.
#[derive(Debug, Clone, Serialize)]
pub struct LoadedProject {
    /// The project.
    pub project: Project,
    /// Per-item revalidation outcome.
    pub report: ProjectReloadReport,
}

/// A registered ICC profile.
#[derive(Debug, Clone, Serialize)]
pub struct RegisteredProfile {
    /// Opaque handle, the only thing settings may reference.
    pub handle: String,
    /// Human description read from the profile, for display.
    pub description: String,
}

/// Every preset, validated against the probed capability registry.
///
/// Validation needs the registry, and probing it spawns helper processes. If no probe has
/// happened yet the presets are still returned, validated against `None` — which reports
/// structural problems but not "this build has no HEIC encoder". That is a weaker answer,
/// and it is better than making the preset list wait on a probe.
#[tauri::command]
pub fn presets_list(state: State<'_, AppState>) -> DoResult<PresetLibrary> {
    let registry = state.capabilities.read().clone();
    let (presets, validations) = state.presets.list(registry.as_ref());
    Ok(PresetLibrary {
        presets,
        validations,
    })
}

/// Create or update a user preset. Built-in presets cannot be overwritten; saving over one
/// is refused with the reason rather than silently shadowing it.
#[tauri::command]
pub fn preset_save(state: State<'_, AppState>, preset: Preset) -> DoResult<Preset> {
    if do_presets::builtin::is_builtin_id(&preset.id) {
        return Err(DoError::new(
            ErrorCode::PreflightRejected,
            "Built-in presets cannot be changed",
        )
        .with_detail(format!("`{}` is a built-in preset", preset.id))
        .with_suggestion("Save it under a new name to make an editable copy."));
    }
    state.presets.save(&preset)
}

/// Delete a user preset.
#[tauri::command]
pub fn preset_delete(state: State<'_, AppState>, id: String) -> DoResult<()> {
    if do_presets::builtin::is_builtin_id(&id) {
        return Err(DoError::new(
            ErrorCode::PreflightRejected,
            "Built-in presets cannot be deleted",
        )
        .with_detail(format!("`{id}` is a built-in preset")));
    }
    state.presets.delete(&id)
}

/// Import a preset from a file the user picks.
#[tauri::command]
pub async fn preset_import(state: State<'_, AppState>) -> DoResult<Option<ImportedPreset>> {
    let picked = state
        .app
        .dialog()
        .file()
        .add_filter("DetailOriented preset", &["json"])
        .blocking_pick_file();
    let Some(path) = picked.and_then(|p| p.as_path().map(PathBuf::from)) else {
        return Ok(None);
    };
    let loaded = state.presets.import(&path)?;
    let registry = state.capabilities.read().clone();
    let validation = do_presets::validate::validate_preset(&loaded.preset, registry.as_ref());
    Ok(Some(ImportedPreset {
        preset: loaded.preset,
        validation,
    }))
}

/// Export a preset to a file the user picks. Returns the display path, or `None` if the
/// dialog was dismissed.
#[tauri::command]
pub async fn preset_export(state: State<'_, AppState>, id: String) -> DoResult<Option<String>> {
    let preset = state.presets.get(&id)?;
    let chosen = state
        .app
        .dialog()
        .file()
        .set_file_name(format!("{}.json", preset.id))
        .add_filter("DetailOriented preset", &["json"])
        .blocking_save_file();
    let Some(path) = chosen.and_then(|p| p.as_path().map(PathBuf::from)) else {
        return Ok(None);
    };
    state.presets.export(&id, &path)?;
    Ok(Some(do_fs::display_path(&path)))
}

/// Save a project. `save_as` (or having no open project file) opens the save dialog;
/// otherwise it writes back over the file the project came from.
#[tauri::command]
pub async fn project_save(
    state: State<'_, AppState>,
    project: Project,
    save_as: bool,
) -> DoResult<Option<String>> {
    let current = state.open_project.lock().clone();
    let target = match (save_as, current) {
        (false, Some(existing)) => Some(existing),
        _ => state
            .app
            .dialog()
            .file()
            .set_file_name(format!("{}.dopro.json", sanitise(&project.name)))
            .add_filter("DetailOriented project", &["json"])
            .blocking_save_file()
            .and_then(|p| p.as_path().map(PathBuf::from)),
    };
    let Some(path) = target else {
        return Ok(None);
    };
    do_presets::projects::save_project(&path, &project)?;
    *state.open_project.lock() = Some(path.clone());
    Ok(Some(do_fs::display_path(&path)))
}

/// Load a project and revalidate every source it references.
///
/// Loading a project **re-authorises** each referenced file: a project is a document that
/// can be shared, so the paths inside it are untrusted input, exactly like a dropped path.
/// Files that no longer exist or have changed are reported in the reload report rather than
/// being quietly dropped or quietly used.
#[tauri::command]
pub async fn project_load(state: State<'_, AppState>) -> DoResult<Option<LoadedProject>> {
    let picked = state
        .app
        .dialog()
        .file()
        .add_filter("DetailOriented project", &["json"])
        .blocking_pick_file();
    let Some(path) = picked.and_then(|p| p.as_path().map(PathBuf::from)) else {
        return Ok(None);
    };
    let loaded = do_presets::projects::load_project(&path)?;
    let report = do_presets::projects::revalidate_project(&loaded.project);
    *state.open_project.lock() = Some(path);
    Ok(Some(LoadedProject {
        project: loaded.project,
        report,
    }))
}

/// Let the user choose an ICC profile and register it, returning its handle.
///
/// Colour settings reference the handle, never the path — an ICC profile is a file the
/// engine will read, so it goes through the same authorisation as an image.
#[tauri::command]
pub async fn register_icc_profile(
    state: State<'_, AppState>,
) -> DoResult<Option<RegisteredProfile>> {
    let picked = state
        .app
        .dialog()
        .file()
        .add_filter("ICC colour profile", &["icc", "icm"])
        .blocking_pick_file();
    let Some(path) = picked.and_then(|p| p.as_path().map(PathBuf::from)) else {
        return Ok(None);
    };
    let (handle, canonical) = state.registry.write().register_icc_profile(&path)?;
    let description = icc_description(&canonical).unwrap_or_else(|| {
        canonical
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "colour profile".to_string())
    });
    Ok(Some(RegisteredProfile {
        handle,
        description,
    }))
}

/// Read the `desc` tag of an ICC profile for display.
///
/// This parses only the profile's tag table — enough to find the description — and never
/// applies the profile; transforms are `do-color`'s business, in a worker. A profile whose
/// header does not parse returns `None` and the file name is shown instead, because a
/// missing label is a cosmetic problem and refusing the profile over it would not be.
fn icc_description(path: &std::path::Path) -> Option<String> {
    let data = std::fs::read(path).ok()?;
    // Header is 128 bytes; then a u32 tag count, then 12 bytes per tag entry.
    if data.len() < 132 || &data[36..40] != b"acsp" {
        return None;
    }
    let count = u32::from_be_bytes(data[128..132].try_into().ok()?) as usize;
    for i in 0..count.min(200) {
        let base = 132 + i * 12;
        if data.len() < base + 12 {
            return None;
        }
        let sig = &data[base..base + 4];
        let offset = u32::from_be_bytes(data[base + 4..base + 8].try_into().ok()?) as usize;
        let size = u32::from_be_bytes(data[base + 8..base + 12].try_into().ok()?) as usize;
        if sig != b"desc" || data.len() < offset + size || size < 12 {
            continue;
        }
        let tag = &data[offset..offset + size];
        return match &tag[0..4] {
            // `mluc`: UTF-16BE records; take the first.
            b"mluc" if size >= 28 => {
                let len = u32::from_be_bytes(tag[20..24].try_into().ok()?) as usize;
                let off = u32::from_be_bytes(tag[24..28].try_into().ok()?) as usize;
                let end = off.checked_add(len)?;
                if end > size || len < 2 {
                    return None;
                }
                let units: Vec<u16> = tag[off..end]
                    .chunks_exact(2)
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect();
                Some(
                    String::from_utf16_lossy(&units)
                        .trim_end_matches('\0')
                        .to_string(),
                )
            }
            // `desc`: legacy ASCII record with a length prefix.
            b"desc" if size >= 12 => {
                let len = u32::from_be_bytes(tag[8..12].try_into().ok()?) as usize;
                let end = 12usize.checked_add(len)?;
                if end > size {
                    return None;
                }
                Some(
                    String::from_utf8_lossy(&tag[12..end])
                        .trim_end_matches('\0')
                        .to_string(),
                )
            }
            _ => None,
        }
        .filter(|s| !s.trim().is_empty());
    }
    None
}

/// Reveal a produced file in the OS file manager.
///
/// This is the one command that takes a **display path** from the page, and it is the one
/// place a display path is acceptable: nothing is read or written, the path is checked to
/// exist, and only its *containing directory* is opened. The alternative — opening the file
/// itself — would hand an arbitrary path to the shell's file-association handler, which is
/// how "reveal in folder" becomes "execute". Opening a directory cannot do that.
#[tauri::command]
pub fn open_path_in_file_manager(
    _state: State<'_, AppState>,
    display_path: String,
) -> DoResult<()> {
    let path = PathBuf::from(&display_path);
    let dir = if path.is_dir() {
        path.clone()
    } else {
        path.parent()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .ok_or_else(|| {
                DoError::new(ErrorCode::Io, "That location no longer exists")
                    .with_detail(display_path.clone())
            })?
    };

    // Exact executable paths and argument arrays; never a shell string. The directory is a
    // separate argument, so a name containing quotes, `&` or a newline is inert.
    let mut command = if cfg!(windows) {
        let mut c = std::process::Command::new("C:\\Windows\\explorer.exe");
        c.arg(&dir);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("/usr/bin/open");
        c.arg(&dir);
        c
    } else {
        let mut c = std::process::Command::new("/usr/bin/xdg-open");
        c.arg(&dir);
        c
    };
    // `explorer.exe` returns a non-zero exit code even on success, so the status is not
    // checked on Windows; a spawn failure still is.
    command.spawn().map_err(|e| {
        DoError::new(ErrorCode::Io, "The file manager could not be opened")
            .with_detail(format!("{}: {e}", dir.display()))
    })?;
    Ok(())
}

/// Reduce a project name to something usable as a default file name.
fn sanitise(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if do_fs::INVALID_NAME_CHARS.contains(&c) || (c as u32) < 0x20 {
                '-'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches('.').to_string();
    if trimmed.is_empty() || do_fs::is_reserved_name(&trimmed) {
        "project".to_string()
    } else {
        trimmed.chars().take(80).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_names_become_safe_file_names() {
        assert_eq!(sanitise("Client work"), "Client work");
        assert_eq!(sanitise("a/b:c*d"), "a-b-c-d");
        assert_eq!(sanitise("   "), "project");
        assert_eq!(sanitise("CON"), "project");
        assert_eq!(sanitise("trailing."), "trailing");
        assert_eq!(sanitise(&"x".repeat(200)).len(), 80);
    }

    #[test]
    fn an_icc_description_is_read_or_absent_but_never_invented() {
        let d = tempfile::tempdir().unwrap();
        // Not a profile at all.
        let junk = d.path().join("a.icc");
        std::fs::write(&junk, b"not a profile").unwrap();
        assert_eq!(icc_description(&junk), None);

        // A minimal profile with one legacy `desc` tag.
        let text = b"sRGB test\0";
        let mut profile = vec![0u8; 128];
        profile[36..40].copy_from_slice(b"acsp");
        profile.extend_from_slice(&1u32.to_be_bytes()); // one tag
        let tag_offset = 132u32 + 12;
        let tag_size = 12u32 + text.len() as u32;
        profile.extend_from_slice(b"desc");
        profile.extend_from_slice(&tag_offset.to_be_bytes());
        profile.extend_from_slice(&tag_size.to_be_bytes());
        profile.extend_from_slice(b"desc");
        profile.extend_from_slice(&0u32.to_be_bytes());
        profile.extend_from_slice(&(text.len() as u32).to_be_bytes());
        profile.extend_from_slice(text);
        let good = d.path().join("b.icc");
        std::fs::write(&good, &profile).unwrap();
        assert_eq!(icc_description(&good).as_deref(), Some("sRGB test"));
    }

    #[test]
    fn a_truncated_profile_does_not_panic() {
        let d = tempfile::tempdir().unwrap();
        let mut profile = vec![0u8; 128];
        profile[36..40].copy_from_slice(b"acsp");
        profile.extend_from_slice(&9999u32.to_be_bytes()); // lies about the tag count
        let p = d.path().join("c.icc");
        std::fs::write(&p, &profile).unwrap();
        assert_eq!(icc_description(&p), None);
    }
}
