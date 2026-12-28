//! Safe output writing for DetailOriented Pro.
//!
//! This crate is the only place in the application that is allowed to create, replace or
//! rename user files. It provides four independent pieces, in the order the batch engine
//! uses them:
//!
//! 1. [`authorize`] — every absolute path that crosses into the engine must be *authorised*
//!    first: canonicalised, checked against the registered sources/roots, and checked for
//!    symlinks (rejected unless explicitly opted in) and for output-inside-scan-root
//!    recursion.
//! 2. [`naming`] — the output naming template parser/validator/renderer.
//! 3. [`preflight`] — everything that can be known about a planned batch *before* any
//!    pixel is touched: duplicate names, reserved Windows names, case-insensitive
//!    collisions, long paths, Unicode normalisation hazards, source==destination,
//!    existing-file collisions under the selected policy, and a disk-space estimate.
//! 4. [`writer`] — the commit procedure: temp file in the destination directory, write,
//!    `fsync`, verify size + BLAKE3 digest, re-check the collision, atomic replace.
//!
//! Invariants enforced here and covered by tests:
//!
//! * A source file is **never** deleted or truncated by this crate.
//! * A failed, cancelled or disk-full commit leaves the destination exactly as it was.
//! * A destination that appears between preflight and commit is detected at commit time.
//! * Temporary files always live in the destination directory, i.e. on the destination
//!   volume, so the final replace is a rename and not a cross-volume copy.
//!
//! See `docs/adr/0005-file-safety-procedure.md` for the reasoning and the per-OS
//! semantics of the atomic replacement step.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod authorize;
pub mod naming;
pub mod preflight;
pub mod writer;

pub use authorize::{PathAuthority, SymlinkPolicy};
pub use naming::{NameContext, NamingError, Template, Token};
pub use preflight::{
    preflight, DiskSpaceEstimate, PlannedItem, PreflightOptions, PreflightOutcome,
};
pub use writer::{
    commit, CommitOutcome, CommitRequest, FileSinkFactory, Sink, SinkFactory, TEMP_PREFIX,
};

use std::path::{Path, PathBuf};

/// Strip the Windows extended-length (`\\?\`) prefix for display purposes only.
///
/// [`std::fs::canonicalize`] returns verbatim paths on Windows. Those are what we want to
/// *use* (they bypass the legacy `MAX_PATH` limit), but they are not what a user expects
/// to read, so every user-facing string goes through this function.
pub fn display_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return rest.to_string();
    }
    s.into_owned()
}

/// True on platforms whose default file systems compare file names case-insensitively.
///
/// Used to decide whether two planned outputs collide. macOS APFS can be configured
/// either way; we take the conservative (case-insensitive) view there as well, because a
/// false collision warning is harmless and a missed one overwrites data.
pub const fn case_insensitive_filesystem() -> bool {
    cfg!(any(windows, target_os = "macos"))
}

/// Case-folding used for collision comparison.
pub fn collision_key(name: &str) -> String {
    if case_insensitive_filesystem() {
        name.to_lowercase()
    } else {
        name.to_string()
    }
}

/// Unicode combining-mark ranges stripped by [`normalization_key`].
const COMBINING_RANGES: &[(u32, u32)] = &[
    (0x0300, 0x036F), // combining diacritical marks
    (0x1AB0, 0x1AFF), // combining diacritical marks extended
    (0x1DC0, 0x1DFF), // combining diacritical marks supplement
    (0x20D0, 0x20FF), // combining diacritical marks for symbols
    (0xFE20, 0xFE2F), // combining half marks
];

/// Approximate Unicode-normalisation fold for collision *awareness*.
///
/// A precomposed `é` (U+00E9) and a decomposed `e` + U+0301 are different byte strings but
/// the same file on macOS (HFS+/APFS normalise names) and visually identical everywhere.
/// A correct NFC/NFD implementation needs the Unicode decomposition tables, which this
/// crate deliberately does not carry; instead we strip combining marks so that decomposed
/// forms fold onto their base letters. That is **not** normalisation: it over-folds
/// (`e` and `é` fold together). It is therefore only used to raise a *warning* that two
/// planned names may be the same file on a normalising file system — never to silently
/// rewrite a name or to block an item.
pub fn normalization_key(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        let cp = ch as u32;
        if COMBINING_RANGES
            .iter()
            .any(|(lo, hi)| cp >= *lo && cp <= *hi)
        {
            continue;
        }
        out.extend(ch.to_lowercase());
    }
    out
}

/// True if the name contains characters a normalising file system may rewrite.
///
/// Any non-ASCII character can have more than one Unicode representation, so this is
/// simply "contains non-ASCII". It only drives an informational preflight note.
pub fn has_normalization_hazard(name: &str) -> bool {
    !name.is_ascii()
}

/// Reserved DOS device names that cannot be used as a file name on Windows, with or
/// without an extension, in any letter case.
pub const RESERVED_DEVICE_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// True if `file_name` is (or starts with, before the first dot) a reserved DOS device name.
///
/// Windows resolves `CON`, `con.txt` and even `CON.a.b` to the console device, so the check
/// is on the portion before the first `.`. Enforced on every platform: a batch written on
/// macOS may be copied to Windows.
pub fn is_reserved_name(file_name: &str) -> bool {
    let stem = file_name.split('.').next().unwrap_or("");
    let stem = stem.trim_end_matches([' ', '\t']);
    RESERVED_DEVICE_NAMES
        .iter()
        .any(|r| stem.eq_ignore_ascii_case(r))
}

/// Characters that may not appear in a Windows file name.
pub const INVALID_NAME_CHARS: &[char] = &['<', '>', ':', '"', '|', '?', '*', '/', '\\'];

/// The first invalid character in `file_name`, if any (includes ASCII control characters).
pub fn invalid_name_char(file_name: &str) -> Option<char> {
    file_name
        .chars()
        .find(|c| INVALID_NAME_CHARS.contains(c) || (*c as u32) < 0x20)
}

/// True if the name ends with a dot or a space, which Windows silently strips (turning
/// `a.png.` into `a.png` and creating an unexpected collision).
pub fn has_trailing_dot_or_space(file_name: &str) -> bool {
    matches!(file_name.chars().last(), Some('.') | Some(' '))
}

/// Maximum length of a single path component on all supported file systems.
pub const MAX_COMPONENT_LEN: usize = 255;

/// Legacy Windows path limit. Paths longer than this work only through the extended-length
/// (`\\?\`) form, which is what [`std::fs::canonicalize`] hands us.
pub const LEGACY_MAX_PATH: usize = 259;

/// Append ` (n)` before the extension until the path does not exist. Used by
/// [`do_types::output::CollisionPolicy::Rename`].
pub fn next_free_rename(dest: &Path) -> PathBuf {
    if !dest.exists() {
        return dest.to_path_buf();
    }
    let parent = dest.parent().unwrap_or(Path::new(""));
    let stem = dest
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = dest.extension().map(|s| s.to_string_lossy().into_owned());
    for n in 2..=100_000u64 {
        let name = match &ext {
            Some(e) => format!("{stem} ({n}).{e}"),
            None => format!("{stem} ({n})"),
        };
        let candidate = parent.join(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    dest.to_path_buf()
}

/// Backup name for [`do_types::output::CollisionPolicy::Backup`]: `file.png.bak`, then
/// `file.png.bak.2`, `file.png.bak.3`, … so an existing backup is never destroyed.
pub fn next_free_backup(dest: &Path) -> PathBuf {
    let first = PathBuf::from(format!("{}.bak", dest.to_string_lossy()));
    if !first.exists() {
        return first;
    }
    for n in 2..=100_000u64 {
        let candidate = PathBuf::from(format!("{}.bak.{n}", dest.to_string_lossy()));
        if !candidate.exists() {
            return candidate;
        }
    }
    first
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_names_cover_devices_and_extensions() {
        for n in RESERVED_DEVICE_NAMES {
            assert!(is_reserved_name(n), "{n}");
            assert!(
                is_reserved_name(&format!("{}.png", n.to_lowercase())),
                "{n}"
            );
        }
        assert!(is_reserved_name("CON.a.b"));
        assert!(is_reserved_name("nul"));
        assert!(is_reserved_name("Com9.jpg"));
        assert!(!is_reserved_name("console.png"));
        assert!(!is_reserved_name("COM10.png"));
        assert!(!is_reserved_name("LPT0.png"));
        assert!(!is_reserved_name("my-con.png"));
    }

    #[test]
    fn invalid_chars_and_trailing_punctuation() {
        assert_eq!(invalid_name_char("a<b.png"), Some('<'));
        assert_eq!(invalid_name_char("a:b.png"), Some(':'));
        assert_eq!(invalid_name_char("a/b.png"), Some('/'));
        assert_eq!(invalid_name_char("a\u{1}b.png"), Some('\u{1}'));
        assert_eq!(invalid_name_char("ok name (1).png"), None);
        assert!(has_trailing_dot_or_space("a.png."));
        assert!(has_trailing_dot_or_space("a.png "));
        assert!(!has_trailing_dot_or_space("a.png"));
    }

    #[test]
    fn normalization_key_folds_combining_marks() {
        let precomposed = "cafe\u{0301}.png"; // e + combining acute
        let stripped = "cafe.png";
        assert_eq!(normalization_key(precomposed), normalization_key(stripped));
        assert!(has_normalization_hazard(precomposed));
        assert!(!has_normalization_hazard("cafe.png"));
    }

    #[test]
    fn display_path_strips_verbatim_prefix() {
        assert_eq!(display_path(Path::new(r"\\?\C:\a\b.png")), r"C:\a\b.png");
        assert_eq!(
            display_path(Path::new(r"\\?\UNC\server\share\b.png")),
            r"\\server\share\b.png"
        );
        assert_eq!(display_path(Path::new("/tmp/a.png")), "/tmp/a.png");
    }

    #[test]
    fn rename_and_backup_pick_free_names() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.png");
        assert_eq!(next_free_rename(&dest), dest);
        std::fs::write(&dest, b"x").unwrap();
        assert_eq!(next_free_rename(&dest), dir.path().join("a (2).png"));
        std::fs::write(dir.path().join("a (2).png"), b"x").unwrap();
        assert_eq!(next_free_rename(&dest), dir.path().join("a (3).png"));

        let bak = next_free_backup(&dest);
        assert!(bak.to_string_lossy().ends_with("a.png.bak"));
        std::fs::write(&bak, b"x").unwrap();
        assert!(next_free_backup(&dest)
            .to_string_lossy()
            .ends_with("a.png.bak.2"));
    }
}
