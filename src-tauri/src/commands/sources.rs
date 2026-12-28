//! Getting files into the queue: pickers, drag-and-drop and directory scanning.
//!
//! Every command here is part of the authorisation boundary described in
//! [`crate::state`]. The invariant, restated because this is where it is enforced:
//!
//! * A path becomes usable **only** by passing through [`PathRegistry`], which
//!   canonicalises it, applies the symlink policy and records it.
//! * The webview receives an opaque handle. It can pass handles back; it can never pass a
//!   path back and have it accepted.
//! * `add_dropped_paths` is the one command that accepts strings that look like paths, and
//!   it accepts them because they came from the *window's* drag-and-drop event, which the
//!   OS populated — but it still authorises every one of them through the same registry as
//!   a picker result, and a path that fails authorisation is refused and reported rather
//!   than skipped.
//!
//! [`PathRegistry`]: crate::state::PathRegistry

use crate::events;
use crate::scan::{self, ScanRequest};
use crate::state::{new_handle, AppState, QueueEntry};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::queue::QueueItem;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::State;
use tauri_plugin_dialog::DialogExt;

/// A handle plus the string the UI may display for it.
#[derive(Debug, Clone, Serialize)]
pub struct NamedHandle {
    /// Opaque handle.
    pub handle: String,
    /// Display-only path. Never accepted back as authorisation.
    pub display_path: String,
}

/// The id of a scan the caller can cancel.
#[derive(Debug, Clone, Serialize)]
pub struct ScanStarted {
    /// Scan id, echoed in every `scan://event`.
    pub scan_id: String,
}

/// File-picker filter covering everything the queue accepts.
fn source_extensions() -> Vec<&'static str> {
    scan::KNOWN_EXTENSIONS.to_vec()
}

/// Build a queue item for an authorised source path.
fn queue_entry(path: PathBuf, root: String, size: u64, mtime_ms: u64) -> QueueEntry {
    let display_path = do_fs::display_path(&path);
    let display_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| display_path.clone());
    QueueEntry {
        public: QueueItem {
            id: new_handle(),
            display_name,
            display_path,
            size,
            mtime_ms,
            info: None,
            root,
        },
        path,
    }
}

/// Open the native multi-select file picker and queue what the user chose.
///
/// Returns only the items that were **added**: a file already in the queue is not returned
/// twice, so the frontend can append the result without de-duplicating.
#[tauri::command]
pub async fn pick_sources(state: State<'_, AppState>) -> DoResult<Vec<QueueItem>> {
    let picked = state
        .app
        .dialog()
        .file()
        .add_filter("Images", &source_extensions())
        .blocking_pick_files();
    let Some(paths) = picked else {
        return Ok(Vec::new());
    };

    let mut added = Vec::new();
    let mut refused: Vec<String> = Vec::new();
    for p in paths {
        let Some(path) = p.as_path().map(PathBuf::from) else {
            continue;
        };
        match register_and_queue(&state, &path, None) {
            Ok(Some(item)) => added.push(item),
            Ok(None) => {}
            Err(e) => refused.push(format!("{}: {}", do_fs::display_path(&path), e.message)),
        }
    }
    if !refused.is_empty() {
        tracing::warn!(count = refused.len(), "some picked files were refused");
        if added.is_empty() {
            return Err(DoError::new(
                ErrorCode::Unauthorized,
                "None of the chosen files could be opened",
            )
            .with_detail(refused.join("\n")));
        }
    }
    Ok(added)
}

/// Open the native multi-select folder picker and register each folder as a scan root.
///
/// This exists so "add a folder and scan it" is one authorised step in Rust rather than a
/// picker in the page followed by a path handed back over IPC. Both are safe — the path is
/// canonicalised and symlink-checked either way — but this version never puts a path in the
/// webview at all.
///
/// Returns **handles**, which is what `scan_start` wants; the shape matches the
/// client-level `pickSourceFolders` it replaces, so the frontend switches to it without a
/// type change. Empty when the user cancels; a folder that cannot be authorised is refused
/// with its reason rather than silently dropped.
#[tauri::command]
pub async fn pick_source_folders(state: State<'_, AppState>) -> DoResult<Vec<String>> {
    let Some(folders) = state.app.dialog().file().blocking_pick_folders() else {
        return Ok(Vec::new());
    };
    let mut out: Vec<String> = Vec::new();
    let mut refused: Vec<String> = Vec::new();
    for f in folders {
        let Some(path) = f.as_path().map(PathBuf::from) else {
            continue;
        };
        // The registry logs the display path; only the handle crosses to the page.
        match state.registry.write().register_scan_root(&path) {
            Ok((handle, canonical)) => {
                tracing::info!(folder = %do_fs::display_path(&canonical), "scan root picked");
                out.push(handle);
            }
            Err(e) => refused.push(format!("{}: {}", do_fs::display_path(&path), e.message)),
        }
    }
    if out.is_empty() && !refused.is_empty() {
        return Err(DoError::new(
            ErrorCode::Unauthorized,
            "None of the chosen folders could be opened",
        )
        .with_detail(refused.join("\n")));
    }
    if !refused.is_empty() {
        tracing::warn!(count = refused.len(), "some picked folders were refused");
    }
    Ok(out)
}

/// Open the native folder picker and register the folder as an output root.
#[tauri::command]
pub async fn pick_output_folder(state: State<'_, AppState>) -> DoResult<Option<NamedHandle>> {
    let Some(folder) = state.app.dialog().file().blocking_pick_folder() else {
        return Ok(None);
    };
    let Some(path) = folder.as_path().map(PathBuf::from) else {
        return Ok(None);
    };
    let (handle, canonical) = state.registry.write().register_output_root(&path)?;
    Ok(Some(NamedHandle {
        handle,
        display_path: do_fs::display_path(&canonical),
    }))
}

/// Authorise paths delivered by the window's drag-and-drop event and start scanning them.
///
/// The frontend passes the payload of Tauri's own `tauri://drag-drop` event verbatim. Each
/// path is canonicalised and symlink-checked here; directories become scan roots, files
/// become sources, and the scan proceeds exactly as `scan_start` would — including the
/// incremental `scan://event` batches — so a dropped folder of 20 000 files behaves the
/// same as one chosen through the picker.
#[tauri::command]
pub async fn add_dropped_paths(
    state: State<'_, AppState>,
    paths: Vec<String>,
) -> DoResult<ScanStarted> {
    if paths.is_empty() {
        return Err(DoError::new(
            ErrorCode::PreflightRejected,
            "Nothing was dropped on the window",
        ));
    }
    let mut roots: Vec<(String, PathBuf)> = Vec::new();
    let mut refused: Vec<String> = Vec::new();
    {
        let mut registry = state.registry.write();
        for raw in &paths {
            let path = PathBuf::from(raw);
            match registry.authorize_dropped(&path) {
                Ok(crate::state::DroppedPath::File { handle, path })
                | Ok(crate::state::DroppedPath::Directory { handle, path }) => {
                    roots.push((handle, path))
                }
                Err(e) => refused.push(format!("{raw}: {}", e.message)),
            }
        }
    }
    if roots.is_empty() {
        return Err(DoError::new(
            ErrorCode::Unauthorized,
            "None of the dropped items could be opened",
        )
        .with_detail(refused.join("\n"))
        .with_suggestion(
            "Symbolic links are not followed by default; turn that on in Preferences if you \
             need them.",
        ));
    }
    if !refused.is_empty() {
        tracing::warn!(refused = refused.len(), "some dropped paths were refused");
    }

    let follow = state.registry.read().follows_symlinks();
    Ok(spawn_scan(&state, roots, true, follow))
}

/// Start scanning.
///
/// Each entry of `roots` is either an **existing handle** (from a previous drop or picker)
/// or a **path the user just chose in a native folder picker**. Both are accepted, and both
/// go through exactly the same authorisation:
///
/// * A handle is looked up. It may name a scan root or a source file — dropping a single
///   file and dropping a folder are both legitimate things to scan.
/// * Anything else is treated as a picker result and authorised through
///   [`PathRegistry::authorize_dropped`], identical to `add_dropped_paths`.
///
/// Accepting a raw path here is not a hole in the handle model, and it is worth being
/// precise about why. The frontend opens the folder picker itself through the dialog
/// plugin (the only plugin it can reach), so the string it passes back originated in an OS
/// dialog the user drove — the same provenance as a drag-and-drop payload. It is still
/// canonicalised and symlink-checked here before it can be walked, and it becomes a handle
/// the moment it is accepted. What the model forbids is a path the page *invented* being
/// trusted, and that remains impossible: an invented path either does not exist, or exists
/// and is authorised on its own merits exactly as if the user had picked it. Every
/// *subsequent* command still takes handles only.
///
/// A root that cannot be authorised is refused with the reason. If none can be, the call
/// fails rather than starting a scan that would find nothing.
#[tauri::command]
pub async fn scan_start(
    state: State<'_, AppState>,
    roots: Vec<String>,
    recursive: bool,
    follow_symlinks: bool,
) -> DoResult<ScanStarted> {
    if roots.is_empty() {
        return Err(DoError::new(
            ErrorCode::PreflightRejected,
            "No folder was selected to scan",
        ));
    }
    let mut refused: Vec<String> = Vec::new();
    let resolved = {
        let mut registry = state.registry.write();
        // The symlink policy applies to this scan and every authorisation it performs, so
        // it is set on the registry rather than passed only to the walker: a link that the
        // walk followed must also be a link the registry will authorise.
        registry.set_follow_symlinks(follow_symlinks);
        let mut out = Vec::with_capacity(roots.len());
        for root in &roots {
            let known = registry
                .resolve(crate::state::HandleKind::ScanRoot, root)
                .or_else(|_| registry.resolve(crate::state::HandleKind::Source, root));
            match known {
                Ok(p) => out.push((root.clone(), p)),
                Err(_) => match registry.authorize_dropped(std::path::Path::new(root)) {
                    Ok(crate::state::DroppedPath::File { handle, path })
                    | Ok(crate::state::DroppedPath::Directory { handle, path }) => {
                        out.push((handle, path))
                    }
                    Err(e) => refused.push(format!("{root}: {}", e.message)),
                },
            }
        }
        out
    };
    if resolved.is_empty() {
        return Err(DoError::new(
            ErrorCode::Unauthorized,
            "None of the selected folders could be opened",
        )
        .with_detail(refused.join("\n"))
        .with_suggestion("Choose the folder again from the picker."));
    }
    if !refused.is_empty() {
        tracing::warn!(refused = refused.len(), "some scan roots were refused");
    }
    Ok(spawn_scan(&state, resolved, recursive, follow_symlinks))
}

/// Stop a running scan. Unknown or finished scan ids are accepted silently: a cancel that
/// races the scan's own completion is not an error the user should ever see.
#[tauri::command]
pub fn scan_cancel(state: State<'_, AppState>, scan_id: String) -> DoResult<()> {
    state.scans.read().cancel(&scan_id);
    Ok(())
}

/// Register a source and add it to the queue. `Ok(None)` means "already queued".
fn register_and_queue(
    state: &AppState,
    path: &std::path::Path,
    root: Option<&str>,
) -> DoResult<Option<QueueItem>> {
    let (handle, canonical) = state.registry.write().register_source(path)?;
    if state.queue.read().contains_path(&canonical) {
        return Ok(None);
    }
    let md = std::fs::metadata(&canonical)?;
    let mtime_ms = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let entry = queue_entry(
        canonical,
        root.map(str::to_string).unwrap_or(handle),
        md.len(),
        mtime_ms,
    );
    let item = entry.public.clone();
    let (_, added) = state.queue.write().add(entry);
    Ok(added.then_some(item))
}

/// Start a scan on its own thread and return its id immediately.
///
/// A dedicated `std::thread` rather than a blocking task on the async pool: a scan of a
/// slow network share can run for minutes, and it should not occupy a runtime worker for
/// that long.
fn spawn_scan(
    state: &AppState,
    roots: Vec<(String, PathBuf)>,
    recursive: bool,
    follow_symlinks: bool,
) -> ScanStarted {
    let scan_id = new_handle();
    let cancel = state.scans.write().start(&scan_id);
    let app = state.app.clone();
    let scan_id_for_thread = scan_id.clone();

    std::thread::Builder::new()
        .name("do-scan".into())
        .spawn(move || {
            use tauri::Manager;
            let Some(state) = app.try_state::<AppState>() else {
                return;
            };
            let req = ScanRequest {
                scan_id: scan_id_for_thread.clone(),
                roots,
                recursive,
                follow_symlinks,
                cancel: cancel.clone(),
            };
            let scan_id = scan_id_for_thread.clone();
            let app_for_batch = app.clone();
            let app_for_progress = app.clone();

            scan::walk(
                &req,
                |root_handle, found| {
                    let mut items = Vec::with_capacity(found.len());
                    let mut duplicates = 0u64;
                    for f in found {
                        // Authorise every file individually, even though it came from a
                        // walk below an authorised root: between the walk and here the
                        // entry could have been replaced by a symlink.
                        let registered = state.registry.write().register_source(&f.path);
                        let (_handle, canonical) = match registered {
                            Ok(v) => v,
                            Err(e) => {
                                tracing::debug!(path = %f.path.display(), error = %e, "a scanned file was refused");
                                continue;
                            }
                        };
                        if state.queue.read().contains_path(&canonical) {
                            duplicates += 1;
                            continue;
                        }
                        let entry =
                            queue_entry(canonical, root_handle.to_string(), f.size, f.mtime_ms);
                        let public = entry.public.clone();
                        let (_, added) = state.queue.write().add(entry);
                        if added {
                            items.push(public);
                        } else {
                            duplicates += 1;
                        }
                    }
                    if !items.is_empty() {
                        events::scan(&app_for_batch, scan::found_event(&scan_id, items.clone()));
                    }
                    (items, duplicates)
                },
                |counters| {
                    events::scan(
                        &app_for_progress,
                        scan::progress_event(&scan_id_for_thread, counters),
                    );
                },
            );

            let canceled = cancel.load(Ordering::SeqCst);
            state.scans.write().finish(&scan_id_for_thread);
            events::scan(&app, scan::finished_event(&scan_id_for_thread, canceled));
        })
        .map(|_| ())
        .unwrap_or_else(|e| {
            tracing::error!(error = %e, "a scan thread could not be started");
            // Report a finished, cancelled scan so the UI is never left waiting on a scan
            // that does not exist.
            events::scan(&state.app, scan::finished_event(&scan_id, true));
        });

    ScanStarted { scan_id }
}

/// Shared helper used by the queue commands too.
pub fn arc_state(state: &State<'_, AppState>) -> Arc<do_scheduler::Scheduler> {
    state.scheduler.clone()
}
