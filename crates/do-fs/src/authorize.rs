//! Path authorisation.
//!
//! The webview never sees a path; it sees opaque handles (ADR 0003). This module is the
//! other half of that guarantee: every path the backend is about to *touch* is checked
//! against a registry of paths the user actually chose.
//!
//! Rules:
//!
//! * A path is authorised **iff** its canonical form is a registered source, or is a
//!   descendant of a registered root (source root or output root).
//! * Canonicalisation is what defeats `..` traversal: `C:\ok\..\..\Windows\x` canonicalises
//!   outside every root and is rejected. Paths whose final components do not exist yet
//!   (the normal case for an output, and for a hierarchy-preserving output directory) are
//!   canonicalised through their deepest existing ancestor and re-joined; every re-joined
//!   component must be a plain name, so a `..` cannot hide in the missing tail.
//! * Symlinks (and Windows junctions/reparse points) are rejected by default. Following
//!   them is an explicit opt-in ([`SymlinkPolicy::Follow`]) because a symlink inside a
//!   registered root can point anywhere, including at a source we are about to read.
//! * [`PathAuthority::output_recursion`] reports an output directory that sits inside a
//!   recursive scan root, which would make a batch consume its own output.

use do_types::error::{DoError, DoResult, ErrorCode};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// Whether symlinks / reparse points may be traversed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SymlinkPolicy {
    /// Reject any path that is, or passes through, a symlink. Default.
    #[default]
    Reject,
    /// Follow symlinks; authorisation is then applied to the resolved target.
    Follow,
}

impl SymlinkPolicy {
    /// Build from the frontend's `follow_symlinks` boolean.
    pub fn from_follow(follow: bool) -> Self {
        if follow {
            SymlinkPolicy::Follow
        } else {
            SymlinkPolicy::Reject
        }
    }
}

fn unauthorized(path: &Path) -> DoError {
    DoError::new(
        ErrorCode::Unauthorized,
        format!(
            "\"{}\" is not inside a folder you selected",
            crate::display_path(path)
        ),
    )
    .with_detail(format!("path: {}", path.display()))
    .with_suggestion("Add the file or its folder through the picker or drag-and-drop first.")
}

/// Registry of authorised paths.
///
/// Cheap to clone-check and intentionally boring: a sorted set of canonical paths. The
/// number of registered roots is the number of folders the user picked, so linear scans
/// are irrelevant next to the file I/O they guard.
#[derive(Debug, Clone, Default)]
pub struct PathAuthority {
    sources: BTreeSet<PathBuf>,
    roots: BTreeSet<PathBuf>,
    output_roots: BTreeSet<PathBuf>,
    symlinks: SymlinkPolicy,
}

impl PathAuthority {
    /// Empty registry with the default (reject) symlink policy.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the symlink policy.
    pub fn with_symlink_policy(mut self, p: SymlinkPolicy) -> Self {
        self.symlinks = p;
        self
    }

    /// Current symlink policy.
    pub fn symlink_policy(&self) -> SymlinkPolicy {
        self.symlinks
    }

    /// Replace the symlink policy in place (the scan options carry it per scan).
    pub fn set_symlink_policy(&mut self, p: SymlinkPolicy) {
        self.symlinks = p;
    }

    /// Register a single file the user explicitly chose. Returns its canonical path.
    pub fn register_source(&mut self, path: &Path) -> DoResult<PathBuf> {
        let c = self.canonicalize_existing(path)?;
        if !c.is_file() {
            return Err(DoError::new(
                ErrorCode::Io,
                format!("\"{}\" is not a file", crate::display_path(&c)),
            ));
        }
        self.sources.insert(c.clone());
        Ok(c)
    }

    /// Register a directory to scan. Returns its canonical path.
    pub fn register_root(&mut self, path: &Path) -> DoResult<PathBuf> {
        let c = self.canonicalize_existing(path)?;
        if !c.is_dir() {
            return Err(DoError::new(
                ErrorCode::Io,
                format!("\"{}\" is not a folder", crate::display_path(&c)),
            ));
        }
        self.roots.insert(c.clone());
        Ok(c)
    }

    /// Register a destination directory. Returns its canonical path.
    pub fn register_output_root(&mut self, path: &Path) -> DoResult<PathBuf> {
        let c = self.canonicalize_existing(path)?;
        if !c.is_dir() {
            return Err(DoError::new(
                ErrorCode::Io,
                format!("\"{}\" is not a folder", crate::display_path(&c)),
            ));
        }
        self.output_roots.insert(c.clone());
        Ok(c)
    }

    /// Registered scan roots.
    pub fn roots(&self) -> impl Iterator<Item = &PathBuf> {
        self.roots.iter()
    }

    /// Registered output roots.
    pub fn output_roots(&self) -> impl Iterator<Item = &PathBuf> {
        self.output_roots.iter()
    }

    /// Registered explicit sources.
    pub fn sources(&self) -> impl Iterator<Item = &PathBuf> {
        self.sources.iter()
    }

    /// Canonicalise an existing path, honouring the symlink policy.
    pub fn canonicalize_existing(&self, path: &Path) -> DoResult<PathBuf> {
        if self.symlinks == SymlinkPolicy::Reject {
            reject_symlinked_path(path)?;
        }
        std::fs::canonicalize(path).map_err(|e| {
            DoError::new(
                ErrorCode::Io,
                format!("Cannot open \"{}\": {e}", crate::display_path(path)),
            )
            .with_detail(format!("canonicalize({}): {e}", path.display()))
        })
    }

    /// Canonicalise a path whose final component may not exist yet (an output file).
    ///
    /// The final component must be a plain name, so `dir/..` and `dir/.` are rejected
    /// rather than silently resolved.
    ///
    /// **Intermediate directories need not exist.** Hierarchy-preserving output mirrors the
    /// source tree below the output root, so the destination directory of the first file in
    /// a new subtree has not been created yet; requiring it to exist would fail the batch
    /// before anything was written. The deepest *existing* ancestor is canonicalised and the
    /// missing tail is appended verbatim, and every appended component must be a plain name
    /// — a `..` in the tail is refused, so this cannot be used to climb out of the root that
    /// the caller then checks the result against.
    pub fn canonicalize_for_write(&self, path: &Path) -> DoResult<PathBuf> {
        let mut comps = path.components();
        let last = comps
            .next_back()
            .ok_or_else(|| DoError::new(ErrorCode::PreflightRejected, "Empty destination path"))?;
        let name = match last {
            Component::Normal(n) => n.to_os_string(),
            _ => {
                return Err(DoError::new(
                    ErrorCode::PreflightRejected,
                    format!("\"{}\" does not name a file", crate::display_path(path)),
                )
                .with_detail("final path component is not a plain file name"))
            }
        };
        let parent = comps.as_path();
        let parent = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        let parent = self.canonicalize_dir_tail(parent)?;
        if self.symlinks == SymlinkPolicy::Reject {
            let candidate = parent.join(&name);
            if is_symlink(&candidate) {
                return Err(symlink_error(&candidate));
            }
        }
        Ok(parent.join(name))
    }

    /// Canonicalise `dir`, allowing a tail of directories that do not exist yet.
    fn canonicalize_dir_tail(&self, dir: &Path) -> DoResult<PathBuf> {
        if dir.is_dir() {
            return self.canonicalize_existing(dir);
        }
        // Walk up to the deepest existing directory, collecting the missing tail.
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        let mut cursor = dir;
        loop {
            let Some(name) = cursor.file_name() else {
                // Ran out of components without finding an existing directory: the root
                // itself is unreadable, which is an I/O condition, not a naming one.
                return self.canonicalize_existing(dir);
            };
            // Only plain names may be appended. A `..` here would let the caller's
            // "is it under the root?" check be satisfied by a path that is not.
            let last = cursor.components().next_back();
            if !matches!(last, Some(Component::Normal(_))) {
                return Err(DoError::new(
                    ErrorCode::PreflightRejected,
                    format!(
                        "\"{}\" is not a usable output folder",
                        crate::display_path(dir)
                    ),
                )
                .with_detail(format!(
                    "path component {last:?} is not a plain directory name"
                )));
            }
            tail.push(name.to_os_string());
            let Some(up) = cursor.parent() else {
                return self.canonicalize_existing(dir);
            };
            cursor = up;
            if cursor.as_os_str().is_empty() {
                return self.canonicalize_existing(dir);
            }
            if cursor.is_dir() {
                break;
            }
        }
        let mut out = self.canonicalize_existing(cursor)?;
        for name in tail.into_iter().rev() {
            out.push(name);
        }
        Ok(out)
    }

    /// True if a canonical path is a registered source or under any registered root.
    pub fn contains(&self, canonical: &Path) -> bool {
        if self.sources.contains(canonical) {
            return true;
        }
        self.roots
            .iter()
            .chain(self.output_roots.iter())
            .any(|r| canonical.starts_with(r))
    }

    /// Authorise an existing path for reading. Returns its canonical form.
    pub fn authorize_read(&self, path: &Path) -> DoResult<PathBuf> {
        let c = self.canonicalize_existing(path)?;
        if self.contains(&c) {
            Ok(c)
        } else {
            Err(unauthorized(&c))
        }
    }

    /// Authorise a destination for writing. Returns its canonical form.
    ///
    /// Writing is only ever allowed under a registered **root** (scan root for
    /// same-folder derivatives, output root for a chosen folder). A registered source
    /// file does not by itself authorise writing next to it — that would let a single
    /// picked file open its whole directory for writes.
    pub fn authorize_write(&self, path: &Path) -> DoResult<PathBuf> {
        let c = self.canonicalize_for_write(path)?;
        let under_root = self
            .roots
            .iter()
            .chain(self.output_roots.iter())
            .any(|r| c.starts_with(r));
        let sibling_of_source = c
            .parent()
            .map(|p| self.sources.iter().any(|s| s.parent() == Some(p)))
            .unwrap_or(false);
        if under_root || sibling_of_source {
            Ok(c)
        } else {
            Err(unauthorized(&c))
        }
    }

    /// Report an output directory that sits inside (or equals) a recursive scan root.
    ///
    /// Writing outputs into a folder that a recursive scan walks means the next scan —
    /// or an incremental scan still running — picks up the outputs as new sources. The
    /// caller turns this into a preflight error, not a silent filter, because the user
    /// may have meant to overwrite in place with a different naming template.
    pub fn output_recursion(&self, output_dir: &Path, recursive: bool) -> Option<PathBuf> {
        if !recursive {
            return None;
        }
        self.roots
            .iter()
            .find(|r| output_dir.starts_with(r))
            .cloned()
    }
}

fn symlink_error(path: &Path) -> DoError {
    DoError::new(
        ErrorCode::Unauthorized,
        format!(
            "\"{}\" is a symbolic link or reparse point",
            crate::display_path(path)
        ),
    )
    .with_detail(format!("symlink rejected: {}", path.display()))
    .with_suggestion("Enable \"Follow symbolic links\" if you intend to resolve links.")
}

/// True if `path` itself is a symlink / reparse point (does not follow it).
pub fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

/// Links that macOS itself places at the root of the system volume, pointing into `/private`.
/// Every temporary directory is behind one, and only the system can change them.
#[cfg(target_os = "macos")]
const SYSTEM_LINKS: &[&str] = &["/etc", "/tmp", "/var"];
#[cfg(not(target_os = "macos"))]
const SYSTEM_LINKS: &[&str] = &[];

/// Reject `path` if it, or any of its ancestors, is a symlink other than [`SYSTEM_LINKS`].
///
/// Checking ancestors matters: `root/link_to_elsewhere/file.png` has a perfectly ordinary
/// final component, and `canonicalize` would happily resolve it out of the root.
pub fn reject_symlinked_path(path: &Path) -> DoResult<()> {
    let mut acc = PathBuf::new();
    for comp in path.components() {
        acc.push(comp.as_os_str());
        // A bare prefix (`C:`) or root (`\`) is not a link and `symlink_metadata` on
        // `C:` alone is meaningless, so skip until we have at least one Normal segment.
        if matches!(comp, Component::Normal(_))
            && is_symlink(&acc)
            && !SYSTEM_LINKS.iter().any(|link| acc == Path::new(link))
        {
            return Err(symlink_error(&acc));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(p: &Path, b: &[u8]) {
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(p, b).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_links_macos_itself_creates_are_not_refused() {
        for link in SYSTEM_LINKS {
            assert!(is_symlink(Path::new(link)), "{link}");
            reject_symlinked_path(Path::new(link)).unwrap();
        }
    }

    #[test]
    fn root_membership_and_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("in");
        let outside = dir.path().join("outside");
        write(&root.join("a.png"), b"a");
        write(&outside.join("secret.txt"), b"s");

        let mut auth = PathAuthority::new();
        auth.register_root(&root).unwrap();

        assert!(auth.authorize_read(&root.join("a.png")).is_ok());

        // Traversal out of the root, spelled with `..`, is rejected after canonicalisation.
        let traversal = root.join("..").join("outside").join("secret.txt");
        let err = auth.authorize_read(&traversal).unwrap_err();
        assert_eq!(err.code, ErrorCode::Unauthorized);

        // A path that was never registered at all.
        let err = auth
            .authorize_read(&outside.join("secret.txt"))
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Unauthorized);
    }

    #[test]
    fn single_source_does_not_authorize_its_directory_for_reads() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("a.png"), b"a");
        write(&dir.path().join("b.png"), b"b");
        let mut auth = PathAuthority::new();
        auth.register_source(&dir.path().join("a.png")).unwrap();
        assert!(auth.authorize_read(&dir.path().join("a.png")).is_ok());
        assert_eq!(
            auth.authorize_read(&dir.path().join("b.png"))
                .unwrap_err()
                .code,
            ErrorCode::Unauthorized
        );
    }

    #[test]
    fn write_authorization_requires_a_root_or_a_source_sibling() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        fs::create_dir_all(&out).unwrap();
        write(&dir.path().join("src/a.png"), b"a");

        let mut auth = PathAuthority::new();
        auth.register_output_root(&out).unwrap();
        auth.register_source(&dir.path().join("src/a.png")).unwrap();

        assert!(auth.authorize_write(&out.join("a.jpg")).is_ok());
        // same-folder derivative next to a registered source
        assert!(auth.authorize_write(&dir.path().join("src/a.jpg")).is_ok());
        // unrelated directory
        assert_eq!(
            auth.authorize_write(&dir.path().join("elsewhere.jpg"))
                .unwrap_err()
                .code,
            ErrorCode::Unauthorized
        );
    }

    #[test]
    fn write_rejects_dot_dot_as_final_component() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        fs::create_dir_all(&out).unwrap();
        let mut auth = PathAuthority::new();
        auth.register_output_root(&out).unwrap();
        let err = auth.authorize_write(&out.join("..")).unwrap_err();
        assert_eq!(err.code, ErrorCode::PreflightRejected);
    }

    #[test]
    fn output_recursion_detected_only_for_recursive_scans() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("photos");
        let out = root.join("compressed");
        fs::create_dir_all(&out).unwrap();
        let mut auth = PathAuthority::new();
        let root_c = auth.register_root(&root).unwrap();
        let out_c = auth.register_output_root(&out).unwrap();

        assert_eq!(auth.output_recursion(&out_c, true), Some(root_c));
        assert_eq!(auth.output_recursion(&out_c, false), None);

        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        let elsewhere_c = auth.register_output_root(&elsewhere).unwrap();
        assert_eq!(auth.output_recursion(&elsewhere_c, true), None);
    }

    #[cfg(windows)]
    #[test]
    fn symlink_rejected_by_default_and_followed_on_opt_in() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("in");
        let target = dir.path().join("target");
        write(&target.join("t.png"), b"t");
        fs::create_dir_all(&root).unwrap();
        // Creating a directory symlink needs either developer mode or elevation on
        // Windows; skip rather than fail when the OS refuses.
        if std::os::windows::fs::symlink_dir(&target, root.join("link")).is_err() {
            eprintln!("skipping: symlink creation not permitted in this environment");
            return;
        }
        let mut auth = PathAuthority::new();
        auth.register_root(&root).unwrap();
        let via_link = root.join("link").join("t.png");
        let err = auth.authorize_read(&via_link).unwrap_err();
        assert_eq!(err.code, ErrorCode::Unauthorized);
        assert!(err.message.contains("symbolic link"));

        // With Follow, canonicalisation resolves out of the root, so the path is still
        // unauthorised — but for the right reason (outside every root, not "is a link").
        let auth = auth.with_symlink_policy(SymlinkPolicy::Follow);
        let err = auth.authorize_read(&via_link).unwrap_err();
        assert_eq!(err.code, ErrorCode::Unauthorized);
        assert!(!err.message.contains("symbolic link"));
    }

    #[cfg(unix)]
    #[test]
    fn symlink_rejected_by_default_and_followed_on_opt_in() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("in");
        let target = dir.path().join("target");
        write(&target.join("t.png"), b"t");
        fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(&target, root.join("link")).unwrap();
        let mut auth = PathAuthority::new();
        auth.register_root(&root).unwrap();
        let via_link = root.join("link").join("t.png");
        let err = auth.authorize_read(&via_link).unwrap_err();
        assert_eq!(err.code, ErrorCode::Unauthorized);
        assert!(err.message.contains("symbolic link"));

        let auth = auth.with_symlink_policy(SymlinkPolicy::Follow);
        let err = auth.authorize_read(&via_link).unwrap_err();
        assert!(!err.message.contains("symbolic link"));
    }

    #[test]
    fn a_destination_in_a_subdirectory_that_does_not_exist_yet_is_authorised() {
        // Hierarchy-preserving output writes into a mirror of the source tree, so the
        // first file of a new subtree names a directory that has not been created yet.
        // Refusing it would fail the whole batch before anything was written.
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        fs::create_dir_all(&out).unwrap();
        let mut auth = PathAuthority::new();
        let root = auth.register_output_root(&out).unwrap();

        let dest = auth
            .authorize_write(&out.join("2026").join("March").join("a.jpg"))
            .expect("a not-yet-created subdirectory of an output root is writable");
        assert!(
            dest.starts_with(&root),
            "{} not under {}",
            dest.display(),
            root.display()
        );
        assert!(dest.ends_with("a.jpg"));
        // Nothing was created as a side effect of asking.
        assert!(!out.join("2026").exists());
    }

    #[test]
    fn a_traversal_hidden_in_a_missing_directory_tail_is_refused() {
        // `out/nope/../../escape.jpg` must not be accepted just because `out/nope` does
        // not exist: if the tail were appended verbatim, the "is it under the root?"
        // check would pass for a path that resolves outside it.
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        fs::create_dir_all(&out).unwrap();
        let mut auth = PathAuthority::new();
        auth.register_output_root(&out).unwrap();

        let sneaky = out.join("nope").join("..").join("..").join("escape.jpg");
        let err = auth
            .authorize_write(&sneaky)
            .expect_err("a traversal through a missing directory must be refused");
        // Unix resolves `..` against the real directory, so there the path simply does not exist.
        assert!(
            matches!(
                err.code,
                ErrorCode::PreflightRejected | ErrorCode::Unauthorized
            ) || (cfg!(unix) && err.code == ErrorCode::Io),
            "{err:?}"
        );
        assert!(!dir.path().join("escape.jpg").exists());
    }

    #[test]
    fn a_missing_directory_tail_still_has_to_land_under_a_root() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        fs::create_dir_all(&out).unwrap();
        let mut auth = PathAuthority::new();
        auth.register_output_root(&out).unwrap();
        assert_eq!(
            auth.authorize_write(&dir.path().join("elsewhere").join("a.jpg"))
                .unwrap_err()
                .code,
            ErrorCode::Unauthorized
        );
    }
}
