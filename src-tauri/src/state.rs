//! Shared application state and the authorisation boundary.
//!
//! # The one rule
//!
//! **The webview never supplies a path that reaches the file system.** Every command that
//! touches a file takes an opaque handle — a random UUID with no relationship to the path
//! it names — and the handle can only have been produced by a backend operation that
//! already authorised the path: a native picker, a drag-and-drop event authorised by
//! [`PathRegistry::authorize_dropped`], or a scan below an authorised root.
//!
//! `display_path` fields exist for the UI to *show*, and are deliberately not accepted back
//! as authorisation. A compromised or buggy renderer can therefore ask to read or write
//! only files the user already chose in a native dialog. It is not an OS sandbox — the
//! backend runs with the user's full privileges — but it removes the class of bug where a
//! string from the page becomes a path.
//!
//! # What lives here
//!
//! * [`PathRegistry`] — handles for sources, scan roots, output roots and ICC profiles,
//!   backed by [`do_fs::PathAuthority`] which does the canonicalisation and symlink checks.
//! * [`ArtifactRegistry`] — handles for files the worker wrote inside the session scratch
//!   directory, served over the `do-artifact://` protocol.
//! * [`Queue`] — the list of items the user has added.
//! * [`AppState`] — everything the commands need, including the [`do_scheduler::Scheduler`].

use crate::paths::AppPaths;
use do_fs::authorize::{PathAuthority, SymlinkPolicy};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::queue::{AppSettings, QueueItem};
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tauri::AppHandle;

/// Generate an opaque handle. Random, never derived from the value it names, so a handle
/// cannot be guessed or reverse-engineered into a path by the page holding it.
pub fn new_handle() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn unauthorized(what: &str) -> DoError {
    DoError::new(
        ErrorCode::Unauthorized,
        format!("That {what} is no longer available to this window"),
    )
    .with_detail(format!("unknown or expired {what} handle"))
    .with_suggestion("Add the file again, or reopen the folder.")
}

// ===========================================================================================
// paths
// ===========================================================================================

/// What a registered path is allowed to be used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HandleKind {
    /// A file that may be read and processed.
    Source,
    /// A directory that may be scanned.
    ScanRoot,
    /// A directory that outputs may be written into.
    OutputRoot,
    /// An ICC profile file that may be read.
    IccProfile,
}

impl HandleKind {
    fn noun(self) -> &'static str {
        match self {
            HandleKind::Source => "file",
            HandleKind::ScanRoot => "folder",
            HandleKind::OutputRoot => "output folder",
            HandleKind::IccProfile => "colour profile",
        }
    }
}

/// Opaque handle → authorised absolute path.
pub struct PathRegistry {
    authority: PathAuthority,
    by_handle: HashMap<String, (HandleKind, PathBuf)>,
    /// Reverse index so re-adding the same file reuses its handle instead of growing the
    /// map without bound while the user drags the same folder in repeatedly.
    by_path: HashMap<(HandleKind, PathBuf), String>,
}

impl Default for PathRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl PathRegistry {
    /// An empty registry that rejects symlinks by default (the brief's default).
    pub fn new() -> Self {
        Self {
            authority: PathAuthority::new().with_symlink_policy(SymlinkPolicy::Reject),
            by_handle: HashMap::new(),
            by_path: HashMap::new(),
        }
    }

    /// Follow symlinks during scanning, or refuse them. Off by default.
    pub fn set_follow_symlinks(&mut self, follow: bool) {
        self.authority
            .set_symlink_policy(SymlinkPolicy::from_follow(follow));
    }

    /// True when symlinks are currently followed.
    pub fn follows_symlinks(&self) -> bool {
        self.authority.symlink_policy() == SymlinkPolicy::Follow
    }

    fn insert(&mut self, kind: HandleKind, canonical: PathBuf) -> String {
        if let Some(h) = self.by_path.get(&(kind, canonical.clone())) {
            return h.clone();
        }
        let h = new_handle();
        self.by_path.insert((kind, canonical.clone()), h.clone());
        self.by_handle.insert(h.clone(), (kind, canonical));
        h
    }

    /// Authorise and register a file the user chose. Returns its handle.
    pub fn register_source(&mut self, path: &Path) -> DoResult<(String, PathBuf)> {
        let canonical = self.authority.register_source(path)?;
        let h = self.insert(HandleKind::Source, canonical.clone());
        Ok((h, canonical))
    }

    /// Authorise and register a directory the user chose as a scan root.
    pub fn register_scan_root(&mut self, path: &Path) -> DoResult<(String, PathBuf)> {
        let canonical = self.authority.register_root(path)?;
        let h = self.insert(HandleKind::ScanRoot, canonical.clone());
        Ok((h, canonical))
    }

    /// Authorise and register a directory the user chose as an output root.
    pub fn register_output_root(&mut self, path: &Path) -> DoResult<(String, PathBuf)> {
        let canonical = self.authority.register_output_root(path)?;
        let h = self.insert(HandleKind::OutputRoot, canonical.clone());
        Ok((h, canonical))
    }

    /// Authorise and register an ICC profile file.
    pub fn register_icc_profile(&mut self, path: &Path) -> DoResult<(String, PathBuf)> {
        let canonical = self.authority.register_source(path)?;
        let h = self.insert(HandleKind::IccProfile, canonical.clone());
        Ok((h, canonical))
    }

    /// Register a path that arrived through the window's drag-and-drop event.
    ///
    /// The OS gives us a real path, but it arrived by way of the webview, so it is treated
    /// exactly like a picker result and no more: canonicalised, symlink-checked, and
    /// classified as a file or a directory by the file system rather than by its name.
    pub fn authorize_dropped(&mut self, path: &Path) -> DoResult<DroppedPath> {
        let canonical = self.authority.canonicalize_existing(path)?;
        if canonical.is_dir() {
            let (handle, path) = self.register_scan_root(&canonical)?;
            Ok(DroppedPath::Directory { handle, path })
        } else {
            let (handle, path) = self.register_source(&canonical)?;
            Ok(DroppedPath::File { handle, path })
        }
    }

    /// Resolve a handle of a specific kind.
    pub fn resolve(&self, kind: HandleKind, handle: &str) -> DoResult<PathBuf> {
        match self.by_handle.get(handle) {
            Some((k, p)) if *k == kind => Ok(p.clone()),
            _ => Err(unauthorized(kind.noun())),
        }
    }

    /// Every registered scan root, for preflight's output-recursion check.
    pub fn scan_roots(&self) -> Vec<PathBuf> {
        self.authority.roots().cloned().collect()
    }

    /// Re-authorise a read. Called again at use time, not only at registration time, so a
    /// path that was replaced by a symlink in between is still refused.
    pub fn authorize_read(&self, path: &Path) -> DoResult<PathBuf> {
        self.authority.authorize_read(path)
    }

    /// Authorise a write below a registered output root (or beside an authorised source).
    pub fn authorize_write(&self, path: &Path) -> DoResult<PathBuf> {
        self.authority.authorize_write(path)
    }

    /// Would writing into `output_dir` feed a recursive scan its own output?
    pub fn output_recursion(&self, output_dir: &Path, recursive: bool) -> Option<PathBuf> {
        self.authority.output_recursion(output_dir, recursive)
    }
}

/// Classification of a dropped path.
#[derive(Debug, Clone)]
pub enum DroppedPath {
    /// A single file, registered as a source.
    File {
        /// Source handle.
        handle: String,
        /// Canonical path.
        path: PathBuf,
    },
    /// A directory, registered as a scan root.
    Directory {
        /// Scan-root handle.
        handle: String,
        /// Canonical path.
        path: PathBuf,
    },
}

// ===========================================================================================
// artifacts
// ===========================================================================================

/// A file the worker produced inside the session scratch directory.
#[derive(Debug, Clone)]
pub struct Artifact {
    /// Absolute path inside the scratch directory.
    pub path: PathBuf,
    /// MIME type served by the `do-artifact://` protocol.
    pub content_type: String,
    /// Byte length recorded when the artifact was registered.
    pub bytes: u64,
    /// Geometry of a raw sample buffer, mirrored into `X-DO-*` response headers.
    ///
    /// `None` for PNGs, JSON and encoded outputs: those describe themselves. It is present
    /// only for buffers the page has to interpret with a [`do_types::preview::PixelBufferDesc`],
    /// and it is the *same* descriptor the command result carried — the headers are a
    /// diagnostic mirror, never a second, independently computed answer.
    pub geometry: Option<BufferGeometry>,
}

/// The `PixelBufferDesc` fields the artifact protocol echoes as response headers.
#[derive(Debug, Clone)]
pub struct BufferGeometry {
    /// Pixel width.
    pub width: u32,
    /// Pixel height.
    pub height: u32,
    /// Samples per pixel.
    pub channels: u8,
    /// `u8` | `u16` | `f32`.
    pub format: &'static str,
    /// Row length in bytes.
    pub stride: u32,
}

impl BufferGeometry {
    /// Take the geometry from a descriptor.
    pub fn of(desc: &do_types::preview::PixelBufferDesc) -> Self {
        use do_types::preview::SampleFormat;
        Self {
            width: desc.width,
            height: desc.height,
            channels: desc.channels,
            format: match desc.format {
                SampleFormat::U8 => "u8",
                SampleFormat::U16 => "u16",
                SampleFormat::F32 => "f32",
            },
            stride: desc.stride,
        }
    }
}

/// Handle → artifact. Used by the `do-artifact://` protocol handler, which serves
/// **only** what is in this map, and only inside the session scratch directory.
#[derive(Default)]
pub struct ArtifactRegistry {
    scratch_dir: PathBuf,
    by_handle: HashMap<String, Artifact>,
}

impl ArtifactRegistry {
    /// A registry bound to one scratch directory.
    pub fn new(scratch_dir: PathBuf) -> Self {
        Self {
            scratch_dir,
            by_handle: HashMap::new(),
        }
    }

    /// Register a scratch-relative artifact path produced by a worker.
    ///
    /// The relative path is validated by [`do_protocol::validate_rel_path`] *and* the
    /// resulting absolute path is re-checked against the scratch directory after
    /// canonicalisation, so neither a `..` component nor a symlink planted inside scratch
    /// can escape.
    pub fn register(&mut self, rel_path: &str, content_type: &str) -> DoResult<String> {
        self.register_buffer(rel_path, content_type, None)
    }

    /// Register an artifact, optionally recording the sample-buffer geometry that the
    /// `do-artifact://` handler mirrors into `X-DO-*` headers.
    pub fn register_buffer(
        &mut self,
        rel_path: &str,
        content_type: &str,
        geometry: Option<BufferGeometry>,
    ) -> DoResult<String> {
        do_protocol::validate_rel_path(rel_path)?;
        let joined = self.scratch_dir.join(rel_path);
        let canonical = std::fs::canonicalize(&joined).map_err(|e| {
            DoError::io(format!(
                "the worker reported an artifact that cannot be opened ({}): {e}",
                joined.display()
            ))
        })?;
        let scratch = std::fs::canonicalize(&self.scratch_dir).unwrap_or(self.scratch_dir.clone());
        if !canonical.starts_with(&scratch) {
            return Err(DoError::new(
                ErrorCode::ProtocolError,
                "The image worker returned a file outside its own workspace",
            )
            .with_detail(format!(
                "{} is not under {}",
                canonical.display(),
                scratch.display()
            )));
        }
        let bytes = std::fs::metadata(&canonical).map(|m| m.len()).unwrap_or(0);
        let handle = new_handle();
        self.by_handle.insert(
            handle.clone(),
            Artifact {
                path: canonical,
                content_type: content_type.to_string(),
                bytes,
                geometry,
            },
        );
        Ok(handle)
    }

    /// Look up an artifact by handle.
    pub fn get(&self, handle: &str) -> Option<Artifact> {
        self.by_handle.get(handle).cloned()
    }

    /// Forget artifacts and delete their files. Called when a preview is superseded.
    pub fn forget(&mut self, handles: &[String]) {
        for h in handles {
            if let Some(a) = self.by_handle.remove(h) {
                let _ = std::fs::remove_file(&a.path);
            }
        }
    }

    /// Number of live artifacts (diagnostics).
    pub fn len(&self) -> usize {
        self.by_handle.len()
    }

    /// True when nothing is registered.
    pub fn is_empty(&self) -> bool {
        self.by_handle.is_empty()
    }
}

/// The URL a page uses to fetch an artifact.
///
/// Tauri rewrites custom schemes to `http://<scheme>.localhost/…` on Windows and Android;
/// on the other platforms the scheme is used directly. Both forms are allowed by the CSP in
/// `tauri.conf.json`, and this function emits the one the running platform will accept.
pub fn artifact_url(handle: &str) -> String {
    if cfg!(any(windows, target_os = "android")) {
        format!("http://do-artifact.localhost/{handle}")
    } else {
        format!("do-artifact://localhost/{handle}")
    }
}

// ===========================================================================================
// queue
// ===========================================================================================

/// One queued item as the backend knows it: the public [`QueueItem`] plus the authorised
/// path, which never leaves the backend.
#[derive(Debug, Clone)]
pub struct QueueEntry {
    /// What the UI sees.
    pub public: QueueItem,
    /// Canonical, authorised source path.
    pub path: PathBuf,
}

/// The user's item list, in insertion order.
#[derive(Default)]
pub struct Queue {
    order: Vec<String>,
    by_id: HashMap<String, QueueEntry>,
    /// Canonical path → item id, so the same file added twice is one entry.
    by_path: HashMap<PathBuf, String>,
}

impl Queue {
    /// Add an item, or return the existing id if this exact file is already queued.
    ///
    /// De-duplication is by **canonical path**, which is what makes dragging a folder in
    /// twice, or dragging a file and its parent folder, produce one entry per file rather
    /// than duplicated work and duplicated outputs.
    pub fn add(&mut self, entry: QueueEntry) -> (String, bool) {
        if let Some(existing) = self.by_path.get(&entry.path) {
            return (existing.clone(), false);
        }
        let id = entry.public.id.clone();
        self.by_path.insert(entry.path.clone(), id.clone());
        self.order.push(id.clone());
        self.by_id.insert(id.clone(), entry);
        (id, true)
    }

    /// True if this canonical path is already queued.
    pub fn contains_path(&self, path: &Path) -> bool {
        self.by_path.contains_key(path)
    }

    /// Look up an entry.
    pub fn get(&self, id: &str) -> DoResult<QueueEntry> {
        self.by_id
            .get(id)
            .cloned()
            .ok_or_else(|| unauthorized("file"))
    }

    /// Replace an entry (after inspection fills in `info`).
    pub fn put(&mut self, entry: QueueEntry) {
        if let Some(slot) = self.by_id.get_mut(&entry.public.id) {
            *slot = entry;
        }
    }

    /// Attach an inspection result to an item, under a single write lock.
    ///
    /// This exists so callers never have to read an entry, mutate the copy and write it
    /// back: `parking_lot`'s `RwLock` is not reentrant, and a read guard that outlives its
    /// statement (which is what an `if let` scrutinee does in edition 2021) turns that
    /// pattern into a deadlock that wedges the whole queue for the rest of the session.
    ///
    /// Returns `false` when the item is gone — removed from the queue while the inspection
    /// was in flight, which is normal and not an error.
    pub fn set_info(&mut self, id: &str, info: do_types::inspect::ImageInfo) -> bool {
        match self.by_id.get_mut(id) {
            Some(entry) => {
                entry.public.info = Some(info);
                true
            }
            None => false,
        }
    }

    /// Every item, in insertion order.
    pub fn list(&self) -> Vec<QueueItem> {
        self.order
            .iter()
            .filter_map(|id| self.by_id.get(id))
            .map(|e| e.public.clone())
            .collect()
    }

    /// Remove items by id.
    pub fn remove(&mut self, ids: &[String]) {
        for id in ids {
            if let Some(e) = self.by_id.remove(id) {
                self.by_path.remove(&e.path);
            }
        }
        self.order.retain(|id| self.by_id.contains_key(id));
    }

    /// Remove everything.
    pub fn clear(&mut self) {
        self.order.clear();
        self.by_id.clear();
        self.by_path.clear();
    }

    /// Number of queued items.
    pub fn len(&self) -> usize {
        self.order.len()
    }

    /// True when the queue is empty.
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
}

// ===========================================================================================
// scans
// ===========================================================================================

/// A running directory scan, cancellable by id.
#[derive(Default)]
pub struct ScanRegistry {
    running: HashMap<String, Arc<AtomicBool>>,
}

impl ScanRegistry {
    /// Register a new scan and return its cancellation flag.
    pub fn start(&mut self, scan_id: &str) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        self.running.insert(scan_id.to_string(), flag.clone());
        flag
    }

    /// Trip a scan's cancellation flag. Unknown ids are ignored: a scan that already
    /// finished is not an error to cancel.
    pub fn cancel(&self, scan_id: &str) {
        if let Some(f) = self.running.get(scan_id) {
            f.store(true, Ordering::SeqCst);
        }
    }

    /// Cancel everything (window closing).
    pub fn cancel_all(&self) {
        for f in self.running.values() {
            f.store(true, Ordering::SeqCst);
        }
    }

    /// Forget a finished scan.
    pub fn finish(&mut self, scan_id: &str) {
        self.running.remove(scan_id);
    }
}

// ===========================================================================================
// settings persistence
// ===========================================================================================

/// Read the persisted settings, falling back to defaults.
///
/// A settings file this build cannot parse is **kept**, not overwritten: it is renamed with
/// a `.unreadable` suffix so a user who downgraded can still recover it, and the session
/// continues on defaults. Silently discarding a user's preferences is the failure mode this
/// avoids.
pub fn load_settings(path: &Path) -> AppSettings {
    let raw = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return AppSettings::default(),
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "settings could not be read; using defaults");
            return AppSettings::default();
        }
    };
    match serde_json::from_str::<AppSettings>(&raw) {
        Ok(s) => s,
        Err(e) => {
            let kept = path.with_extension("json.unreadable");
            let _ = std::fs::rename(path, &kept);
            tracing::warn!(
                path = %path.display(),
                kept = %kept.display(),
                error = %e,
                "settings were not readable by this version; the old file was kept and defaults are in use"
            );
            AppSettings::default()
        }
    }
}

/// Write settings atomically (temp file in the same directory, then rename), so a crash
/// mid-write cannot leave a truncated settings file that the next launch discards.
pub fn save_settings(path: &Path, settings: &AppSettings) -> DoResult<()> {
    let json = serde_json::to_string_pretty(settings)
        .map_err(|e| DoError::internal(format!("settings could not be serialised: {e}")))?;
    let parent = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(".settings-{}.tmp", new_handle()));
    std::fs::write(&tmp, json.as_bytes())?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(DoError::io(format!(
                "settings could not be saved to {}: {e}",
                path.display()
            )))
        }
    }
}

// ===========================================================================================
// application state
// ===========================================================================================

/// The three display buffers of one preview, as the **worker** described them: handles are
/// still scratch-relative paths to the raw RGBA blocks, never the page-facing artifact
/// handles the PNG copies are registered under.
///
/// This is what `metrics_request` needs and what the page fundamentally cannot supply.
/// `do_metrics::image::load` resolves `PixelBufferDesc::handle` against the scratch
/// directory and reads raw samples per its `stride`/`channels`/`format`; the page only ever
/// sees an artifact-registry token for a `display-<uuid>.png` copy. See
/// `docs/dev/handoffs.md` § "D2 → backend" 1.
#[derive(Debug, Clone)]
pub struct PreviewDisplayBuffers {
    /// The decoded encoded artifact.
    pub output: do_types::preview::PixelBufferDesc,
    /// The processed pre-encode reference.
    pub reference: do_types::preview::PixelBufferDesc,
    /// The original at the common geometry.
    pub original: do_types::preview::PixelBufferDesc,
    /// What `do_pipeline::preview` reported about an HDR source.
    pub sdr_rendering_of_hdr: bool,
}

impl PreviewDisplayBuffers {
    /// The distinct scratch-relative raw blocks these three descriptors point at.
    ///
    /// The pipeline may hand back the same handle for two stages (an exact preview of a
    /// pass-through export has an output identical to its reference), so the list is
    /// deduplicated before anything deletes from it.
    pub fn raw_rel_paths(&self) -> Vec<String> {
        let mut v = Vec::with_capacity(3);
        for h in [&self.output, &self.reference, &self.original] {
            if !v.contains(&h.handle) {
                v.push(h.handle.clone());
            }
        }
        v
    }

    /// The metrics inputs for these buffers.
    ///
    /// `sdr_path` is derived from the preview's own report plus the settings it was made
    /// with — never from anything the page said. `do_pipeline` sets
    /// `sdr_rendering_of_hdr` on **every** HDR path (`do_color::display`), so `false`
    /// really does mean the source was SDR, and `HdrUnmapped` (which `do_metrics` refuses)
    /// cannot arise from a preview this application produced.
    pub fn metrics_buffers(
        &self,
        settings: &do_types::settings::ExportSettings,
        region_rect: Option<do_types::geometry::CropRect>,
    ) -> do_types::metrics::MetricsBuffers {
        use do_types::color::HdrPolicy;
        use do_types::metrics::SdrPathStatus;
        do_types::metrics::MetricsBuffers {
            output_display: self.output.clone(),
            reference_display: self.reference.clone(),
            original_display: self.original.clone(),
            sdr_path: if self.sdr_rendering_of_hdr {
                SdrPathStatus::HdrMappedToSdr {
                    policy: match &settings.color.hdr {
                        HdrPolicy::ToneMap {
                            operator,
                            target_nits,
                        } => format!("tone map, {operator:?} operator, {target_nits} nits target"),
                        // `do_color::display` clips at BT.2408 graphics white when no
                        // operator is chosen, and says so in the preview's warnings.
                        HdrPolicy::PreserveOrFail => {
                            "no tone-mapping operator was chosen, so the preview pipeline \
                             clipped the HDR source to SDR"
                                .to_string()
                        }
                    },
                }
            } else {
                SdrPathStatus::Sdr
            },
            region_rect,
        }
    }
}

/// What the last successful preview of an item was, so a follow-up question about it
/// (histograms and metrics) can be answered without the page having to send settings or
/// pixel descriptors back.
///
/// Keyed by item id and stamped with the preview's `cache_key`: a caller that asks about a
/// cache key this no longer matches is told the preview is stale rather than being handed
/// distributions or scores for different settings.
#[derive(Debug, Clone)]
pub struct PreviewMemo {
    /// Cache key of the preview these values came from.
    pub cache_key: String,
    /// The settings that preview was produced with.
    pub settings: do_types::settings::ExportSettings,
    /// The frame index it previewed.
    pub frame_index: u32,
    /// Scratch-relative path of the complete encoded artifact, for an exact preview only.
    pub encoded_rel: Option<String>,
    /// The raw display buffers, as the worker described them.
    pub display: PreviewDisplayBuffers,
}

/// Everything the commands share.
pub struct AppState {
    /// Tauri handle, used to emit events.
    pub app: AppHandle,
    /// Resolved locations.
    pub paths: AppPaths,
    /// Authorisation boundary.
    pub registry: RwLock<PathRegistry>,
    /// Artifacts served over `do-artifact://`.
    pub artifacts: RwLock<ArtifactRegistry>,
    /// The user's item list.
    pub queue: RwLock<Queue>,
    /// Running scans.
    pub scans: RwLock<ScanRegistry>,
    /// Worker pool, batch engine and journal.
    pub scheduler: Arc<do_scheduler::Scheduler>,
    /// Preset store (JSON files in the app data directory).
    pub presets: do_presets::store::PresetStore,
    /// Project store.
    pub projects: do_presets::projects::ProjectStore,
    /// Persisted UI settings.
    pub settings: RwLock<AppSettings>,
    /// Capability registry, probed lazily and cached.
    pub capabilities: RwLock<Option<do_types::capability::CapabilityRegistry>>,
    /// Path of the currently open project file, if any (for "Save" versus "Save as").
    pub open_project: Mutex<Option<PathBuf>>,
    /// Monotonic counter behind every event sequence number.
    pub event_seq: AtomicU64,
    /// In-flight interactive request ids, by their UI-supplied id.
    pub interactive: Mutex<HashMap<u64, u64>>,
    /// Cancellation flags for running target searches, by their UI-supplied request id.
    pub searches: Mutex<HashMap<u64, Arc<AtomicBool>>>,
    /// The most recent successful preview per item id.
    pub previews: Mutex<HashMap<String, PreviewMemo>>,
}

impl AppState {
    /// Next event sequence number. One counter for the whole session, so the frontend can
    /// order events across channels and detect a gap after a reconnect.
    pub fn next_seq(&self) -> u64 {
        self.event_seq.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// The preview artifact host: scratch directory, artifact registry and preview memo.
    ///
    /// Everything the interactive commands do with preview and metrics artifacts goes
    /// through this, and it borrows nothing else — so the same code path an integration
    /// test drives is the one the application runs (`AppState` itself cannot be built
    /// without a Tauri window).
    pub fn preview_host(&self) -> crate::commands::interactive::PreviewHost<'_> {
        crate::commands::interactive::PreviewHost {
            scratch: &self.paths.scratch_dir,
            artifacts: &self.artifacts,
            previews: &self.previews,
        }
    }

    /// Resolve a queue item id to its authorised path, re-checking authorisation.
    pub fn source_path(&self, item_id: &str) -> DoResult<PathBuf> {
        let entry = self.queue.read().get(item_id)?;
        self.registry.read().authorize_read(&entry.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_types::queue::QueueItem;

    fn entry(id: &str, path: &str) -> QueueEntry {
        QueueEntry {
            public: QueueItem {
                id: id.to_string(),
                display_name: format!("{id}.jpg"),
                display_path: path.to_string(),
                size: 100,
                mtime_ms: 0,
                info: None,
                root: "root".to_string(),
            },
            path: PathBuf::from(path),
        }
    }

    /// A minimal but *real* `ImageInfo`: the type has no `Default`, deliberately, because
    /// every field of an inspection result is supposed to come from the file.
    fn some_info() -> do_types::inspect::ImageInfo {
        do_types::inspect::ImageInfo {
            format: do_types::Format::Jpeg,
            variant: "baseline JPEG, 8-bit, 3 components, 4:2:0, 1 scan".into(),
            inspected_by: do_types::EngineId::Builtin,
            width: 1024,
            height: 768,
            orientation: None,
            density: None,
            pixel_model: do_types::capability::PixelModel::Ycbcr,
            channels: 3,
            precision: do_types::capability::SamplePrecision::Int8,
            alpha: do_types::inspect::AlphaMode::None,
            icc: None,
            cicp: None,
            chroma: Some(do_types::inspect::ChromaSubsampling::Yuv420),
            progressive: false,
            frames: vec![do_types::inspect::FrameInfo {
                index: 0,
                width: 1024,
                height: 768,
                x: 0,
                y: 0,
                duration_ms: None,
                disposal: None,
                blend: None,
            }],
            is_animation: false,
            loop_count: None,
            layers: None,
            hdr_signaled: false,
            file_size: 286_269,
            file_digest: "9609f4de962615288a722d41c695cb38".into(),
            metadata: vec![],
            jxl_reconstruction_eligible: true,
            warnings: vec![],
        }
    }

    #[test]
    fn adding_the_same_canonical_path_twice_is_one_entry() {
        let mut q = Queue::default();
        let (id, added) = q.add(entry("a", "/src/a.jpg"));
        assert!(added);
        let (again, added_again) = q.add(entry("b", "/src/a.jpg"));
        assert!(
            !added_again,
            "the second add must not create a second entry"
        );
        assert_eq!(again, id, "the existing id is returned, not the new one");
        assert_eq!(q.len(), 1);
    }

    #[test]
    fn attaching_an_inspection_result_needs_only_a_write_lock() {
        // The regression this pins: `inspect_item` used to read the entry, mutate a copy
        // and write it back. In edition 2021 the read guard from an `if let` scrutinee
        // lives until the end of the `if let` block, so the write inside deadlocked a
        // non-reentrant `RwLock` — the queue lock was then held for the rest of the
        // session and *every* queue command hung, including `queue_list`.
        //
        // Taking the write lock and calling `set_info` through it is the shape that cannot
        // deadlock, and this test executes exactly that shape.
        let queue = parking_lot::RwLock::new(Queue::default());
        let (id, _) = queue.write().add(entry("a", "/src/a.jpg"));

        assert!(queue.write().set_info(&id, some_info()));

        let listed = queue.read().list();
        let info = listed[0].info.as_ref().expect("the info was attached");
        assert_eq!((info.width, info.height), (1024, 768));
    }

    #[test]
    fn attaching_to_an_item_that_was_removed_meanwhile_is_not_an_error() {
        let mut q = Queue::default();
        let (id, _) = q.add(entry("a", "/src/a.jpg"));
        q.remove(std::slice::from_ref(&id));
        assert!(
            !q.set_info(&id, some_info()),
            "a removed item reports false rather than reviving itself"
        );
        assert!(q.is_empty());
    }

    #[test]
    fn removing_an_item_frees_its_path_so_it_can_be_added_again() {
        let mut q = Queue::default();
        let (id, _) = q.add(entry("a", "/src/a.jpg"));
        q.remove(&[id]);
        let (_, added) = q.add(entry("c", "/src/a.jpg"));
        assert!(added, "the path index must be cleared by remove");
        assert_eq!(q.len(), 1);
    }

    #[test]
    fn a_handle_is_only_valid_for_the_kind_it_was_registered_as() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.png");
        std::fs::write(&file, b"x").unwrap();
        let mut reg = PathRegistry::new();
        let (handle, _) = reg.register_source(&file).unwrap();

        assert!(reg.resolve(HandleKind::Source, &handle).is_ok());
        // The same handle must not open a door it was not issued for.
        for kind in [
            HandleKind::ScanRoot,
            HandleKind::OutputRoot,
            HandleKind::IccProfile,
        ] {
            assert_eq!(
                reg.resolve(kind, &handle).unwrap_err().code,
                ErrorCode::Unauthorized,
                "{kind:?} accepted a source handle"
            );
        }
        // And an invented handle opens nothing.
        assert_eq!(
            reg.resolve(HandleKind::Source, "not-a-handle")
                .unwrap_err()
                .code,
            ErrorCode::Unauthorized
        );
    }

    #[test]
    fn registering_the_same_path_twice_reuses_its_handle() {
        // Dragging the same folder in repeatedly must not grow the map without bound.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.png");
        std::fs::write(&file, b"x").unwrap();
        let mut reg = PathRegistry::new();
        let (h1, p1) = reg.register_source(&file).unwrap();
        let (h2, p2) = reg.register_source(&file).unwrap();
        assert_eq!(h1, h2);
        assert_eq!(p1, p2);
    }

    #[test]
    fn an_artifact_handle_only_resolves_inside_the_session_scratch_directory() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = dir.path().join("scratch");
        std::fs::create_dir_all(scratch.join("previews")).unwrap();
        std::fs::write(scratch.join("previews").join("a.rgba"), b"abcd").unwrap();
        std::fs::write(dir.path().join("outside.bin"), b"nope").unwrap();

        let mut reg = ArtifactRegistry::new(scratch.clone());
        let handle = reg
            .register("previews/a.rgba", "application/octet-stream")
            .expect("a scratch-relative artifact registers");
        let got = reg.get(&handle).expect("and resolves");
        assert_eq!(got.bytes, 4);
        assert_eq!(got.content_type, "application/octet-stream");
        assert!(got.geometry.is_none());

        // Traversal is refused by `validate_rel_path` before the filesystem is touched.
        assert_eq!(
            reg.register("../outside.bin", "application/octet-stream")
                .unwrap_err()
                .code,
            ErrorCode::ProtocolError
        );
        // An absolute path likewise.
        assert!(reg
            .register(
                &dir.path().join("outside.bin").display().to_string(),
                "application/octet-stream"
            )
            .is_err());
        // An unknown handle is simply absent, not an error the page can distinguish.
        assert!(reg.get("0123456789abcdef").is_none());
    }

    #[test]
    fn a_registered_sample_buffer_carries_its_geometry_for_the_response_headers() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = dir.path().join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        // 4 pixels x 2 rows of u16 RGBA = 4*4*2 = 32 bytes per row.
        std::fs::write(scratch.join("s.bin"), vec![0u8; 64]).unwrap();
        let desc = do_types::preview::PixelBufferDesc {
            handle: "s.bin".to_string(),
            width: 4,
            height: 2,
            channels: 4,
            format: do_types::preview::SampleFormat::U16,
            stride: 32,
            premultiplied: false,
            interpretation: "source-referred rgb int16 embedded-icc".to_string(),
        };
        let mut reg = ArtifactRegistry::new(scratch);
        let handle = reg
            .register_buffer(
                "s.bin",
                "application/octet-stream",
                Some(BufferGeometry::of(&desc)),
            )
            .unwrap();
        let g = reg.get(&handle).unwrap().geometry.expect("geometry kept");
        assert_eq!((g.width, g.height, g.channels, g.stride), (4, 2, 4, 32));
        assert_eq!(g.format, "u16");
    }

    #[test]
    fn forgetting_an_artifact_deletes_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = dir.path().join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        let file = scratch.join("a.rgba");
        std::fs::write(&file, b"abcd").unwrap();
        let mut reg = ArtifactRegistry::new(scratch);
        let handle = reg.register("a.rgba", "application/octet-stream").unwrap();
        assert_eq!(reg.len(), 1);
        reg.forget(std::slice::from_ref(&handle));
        assert!(reg.is_empty());
        assert!(reg.get(&handle).is_none());
        assert!(
            !file.exists(),
            "a superseded preview must not linger on disk"
        );
    }

    #[test]
    fn settings_that_cannot_be_parsed_are_kept_aside_rather_than_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, b"{ this is not settings }").unwrap();
        let loaded = load_settings(&path);
        assert_eq!(loaded, AppSettings::default());
        assert!(
            path.with_extension("json.unreadable").is_file(),
            "the user's unreadable file must be preserved, not discarded"
        );
    }

    #[test]
    fn settings_round_trip_and_leave_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cfg").join("settings.json");
        let settings = AppSettings::default();
        save_settings(&path, &settings).unwrap();
        assert_eq!(load_settings(&path), settings);
        let leftovers: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn a_missing_settings_file_is_defaults_and_not_a_warning_loop() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            load_settings(&dir.path().join("nope.json")),
            AppSettings::default()
        );
    }

    #[test]
    fn the_artifact_url_matches_the_scheme_the_platform_actually_serves() {
        let url = artifact_url("0123456789abcdef");
        if cfg!(any(windows, target_os = "android")) {
            assert_eq!(url, "http://do-artifact.localhost/0123456789abcdef");
        } else {
            assert_eq!(url, "do-artifact://localhost/0123456789abcdef");
        }
    }

    #[test]
    fn handles_are_opaque_and_unrelated_to_what_they_name() {
        let a = new_handle();
        let b = new_handle();
        assert_ne!(a, b);
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn a_scan_can_be_cancelled_by_id_and_unknown_ids_are_ignored() {
        let mut reg = ScanRegistry::default();
        let flag = reg.start("scan-1");
        assert!(!flag.load(Ordering::SeqCst));
        reg.cancel("scan-nope"); // a finished scan is not an error to cancel
        assert!(!flag.load(Ordering::SeqCst));
        reg.cancel("scan-1");
        assert!(flag.load(Ordering::SeqCst));
        reg.finish("scan-1");
        // Cancelling again after it finished is still harmless.
        reg.cancel("scan-1");
    }
}
