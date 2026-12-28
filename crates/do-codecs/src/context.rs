//! Where the native bundle lives, and how adapters find libvips and the helper binaries.

use do_types::capability::ResourceLimits;
use do_types::error::{DoError, DoResult, ErrorCode};
use do_vips::Vips;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Names of the managed helper executables this workstream drives, without an extension.
pub mod helpers {
    /// libavif encoder.
    pub const AVIFENC: &str = "avifenc";
    /// libavif decoder.
    pub const AVIFDEC: &str = "avifdec";
    /// Jpegli encoder (built by workstream E from google/jpegli).
    pub const CJPEGLI: &str = "cjpegli";
    /// Jpegli decoder.
    pub const DJPEGLI: &str = "djpegli";
    /// libheif HEVC encoder helper (gated; see ADR 0002).
    pub const HEIF_ENC: &str = "heif-enc";
    /// libheif HEVC decoder helper (gated).
    pub const HEIF_DEC: &str = "heif-dec";
    /// libjxl reference encoder (used only for cross-checks, not the production JXL path).
    pub const CJXL: &str = "cjxl";
    /// libjxl reference decoder.
    pub const DJXL: &str = "djxl";
    /// libjxl `jxlinfo`.
    pub const JXLINFO: &str = "jxlinfo";
    /// SSIMULACRA2 metric tool (workstream F).
    pub const SSIMULACRA2: &str = "ssimulacra2";
    /// Butteraugli metric tool (workstream F).
    pub const BUTTERAUGLI: &str = "butteraugli_main";
}

/// Shared libraries this crate reaches through an *import library* rather than through a
/// runtime loader, and which are therefore delay-loaded (see `build.rs`).
#[cfg(target_os = "windows")]
const DELAY_LOADED: &[&str] = &["libjxl.dll", "libjxl_threads.dll"];
#[cfg(not(target_os = "windows"))]
const DELAY_LOADED: &[&str] = &[];

/// The directory [`ensure_native_loaded`] actually registered with the OS loader, and the
/// outcome of doing so.
///
/// The process has one loader state, so this is set exactly once. It is also the
/// authoritative answer to "where is this installation's native bundle?" —
/// [`ensure_native_discovered`] prefers it over the environment for the reasons written
/// there.
static REGISTERED: std::sync::OnceLock<(PathBuf, Result<(), String>)> = std::sync::OnceLock::new();

/// Make the bundled shared libraries loadable from `bin_dir`, once per process.
///
/// Call this before the first use of any codec that links libjxl. It registers `bin_dir`
/// as a DLL search directory (which on Windows also drops the current directory and `PATH`
/// from the search order) and pre-loads each delay-loaded library by absolute path, so the
/// delay-load thunk finds a module that is already resident. Without it a packaged
/// application would depend on `PATH`, which it must not.
///
/// Idempotent, thread-safe, and cheap after the first call. The result is cached: a second
/// call with a different directory returns the first call's outcome, because the process
/// has only one loader state. The directory of the first call is remembered in
/// [`REGISTERED`] and is what [`ensure_native_discovered`] resolves to.
pub fn ensure_native_loaded(bin_dir: &Path) -> DoResult<()> {
    REGISTERED
        .get_or_init(|| {
            let outcome = (|| {
                do_vips::register_native_dll_directory(bin_dir);
                for name in DELAY_LOADED {
                    do_vips::preload_native_library(bin_dir, name)?;
                }
                Ok(())
            })();
            (bin_dir.to_path_buf(), outcome)
        })
        .1
        .clone()
        .map_err(delay_load_error)
}

/// Ensure the bundle is loaded, from whichever source knows where it is.
///
/// Used by the adapters that link an import library and therefore have no [`CodecContext`]
/// in scope (`ffi_jxl`). Two sources can name the bundle, and the order between them
/// matters:
///
/// 1. **The directory [`ensure_native_loaded`] already registered.** This is a fact about
///    this process — a path that was passed in explicitly (`do-worker --native`, the
///    application's own `AppPaths`) and that the loader has already been pointed at.
/// 2. **`DO_NATIVE_DIR`**, through [`do_vips::default_native_bin_dir`], which appends
///    `<platform>/bin`. This is a development convenience set by `.cargo/config.toml`.
///
/// Before integration pass I1 the environment was consulted **first**, and the function
/// returned [`ErrorCode::Internal`] when it was unset — so a worker started with a
/// perfectly good `--native` but no `DO_NATIVE_DIR` reported libjxl as *unavailable*, and
/// `crates/do-worker/tests/worker_protocol.rs` hit exactly that. Deriving a root from
/// `--native` and setting the variable was a work-around that could not help an
/// **installed** bundle, which is flat (`<resource dir>/native/`, see
/// `src-tauri/src/paths.rs`) and has no `<platform>/bin` suffix to strip. Preferring the
/// registered directory fixes both, and matches what this function's doc always claimed.
///
/// Both sources are idempotent and the first one to run wins for the whole process.
pub fn ensure_native_discovered() -> DoResult<()> {
    let dir = preferred_native_dir(registered_native_dir(), do_vips::default_native_bin_dir())
        .ok_or_else(|| {
            DoError::new(
                ErrorCode::Internal,
                "the native bundle was never registered and DO_NATIVE_DIR is not set",
            )
            .with_suggestion("Call do_codecs::context::ensure_native_loaded() during start-up")
        })?;
    // Idempotent: when `registered` supplied the path this returns the cached outcome of
    // the call that registered it rather than touching the loader again.
    ensure_native_loaded(&dir)
}

/// Which of the two sources names this installation's bundle.
///
/// Pure, so the precedence is checked by a test without reaching into the process-wide
/// loader state or mutating the environment of a running test binary.
fn preferred_native_dir(registered: Option<&Path>, from_env: Option<PathBuf>) -> Option<PathBuf> {
    registered.map(Path::to_path_buf).or(from_env)
}

/// The directory this process registered with the OS loader, if any.
///
/// `None` before the first [`ensure_native_loaded`] call. Exposed so a caller can report
/// which installation answered rather than guessing from the environment.
pub fn registered_native_dir() -> Option<&'static Path> {
    REGISTERED.get().map(|(dir, _)| dir.as_path())
}

/// The structured error for a bundle that could not be registered.
fn delay_load_error(detail: String) -> DoError {
    DoError::new(
        ErrorCode::UnsupportedByEngine,
        "the bundled JPEG XL library could not be loaded from this installation",
    )
    .with_detail(detail)
    .with_suggestion("Check that native/<triple>/bin is complete (scripts/fetch-native.ps1)")
}

/// Shared, cheap-to-clone adapter context.
#[derive(Debug, Clone)]
pub struct CodecContext {
    /// Directory containing the bundled shared libraries and helper executables.
    pub native_bin_dir: PathBuf,
    /// Limits enforced by decoders.
    pub limits: ResourceLimits,
    /// Wall-clock limit for one helper invocation.
    pub helper_timeout: Duration,
    /// Directory for scratch files handed to helper processes. `None` uses the OS temp dir.
    pub scratch_dir: Option<PathBuf>,
}

impl CodecContext {
    /// Build a context for an explicit native directory.
    pub fn new(native_bin_dir: impl Into<PathBuf>) -> Self {
        Self {
            native_bin_dir: native_bin_dir.into(),
            limits: ResourceLimits::default(),
            helper_timeout: Duration::from_secs(600),
            scratch_dir: None,
        }
    }

    /// Discover the native directory from `DO_NATIVE_DIR` (set by `.cargo/config.toml` for
    /// development and by the packaged app for release).
    pub fn discover() -> DoResult<Self> {
        let dir = do_vips::default_native_bin_dir().ok_or_else(|| {
            DoError::new(
                ErrorCode::Internal,
                "DO_NATIVE_DIR is not set; cannot locate the bundled engines",
            )
        })?;
        Ok(Self::new(dir))
    }

    /// Discover, or fall back to an empty path so `probe()` can honestly report every
    /// engine as unavailable instead of failing to construct.
    pub fn discover_or_empty() -> Self {
        Self::discover().unwrap_or_else(|_| Self::new(PathBuf::new()))
    }

    /// Replace the limits.
    pub fn with_limits(mut self, limits: ResourceLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Register this installation's bundle directory with the OS loader.
    pub fn ensure_native(&self) -> DoResult<()> {
        ensure_native_loaded(&self.native_bin_dir)
    }

    /// Load (or return the already-loaded) libvips.
    pub fn vips(&self) -> DoResult<&'static Vips> {
        Vips::load(&self.native_bin_dir)
    }

    /// libvips if it is available, else `None` — for probes that must not fail.
    pub fn vips_opt(&self) -> Option<&'static Vips> {
        self.vips().ok()
    }

    /// Full path a helper executable would have in this installation, whether or not it
    /// exists. Never joins a caller-supplied string: `stem` comes from [`helpers`].
    pub fn helper_path(&self, stem: &str) -> PathBuf {
        let name = if cfg!(windows) {
            format!("{stem}.exe")
        } else {
            stem.to_string()
        };
        self.native_bin_dir.join(name)
    }

    /// Path of a helper that actually exists.
    pub fn helper(&self, stem: &str) -> Option<PathBuf> {
        let p = self.helper_path(stem);
        if p.is_file() {
            Some(p)
        } else {
            None
        }
    }

    /// Require a helper, with the standard "not present" error carrying the searched path.
    pub fn require_helper(&self, stem: &str) -> DoResult<PathBuf> {
        self.helper(stem).ok_or_else(|| {
            DoError::new(
                ErrorCode::UnsupportedByEngine,
                format!("the '{stem}' helper is not present in this installation"),
            )
            .with_detail(format!("looked for {}", self.helper_path(stem).display()))
            .with_suggestion("See docs/dev/native-deps.md for how this helper is built and bundled")
        })
    }

    /// Create a temporary directory for helper scratch files.
    pub fn temp_dir(&self) -> DoResult<tempfile::TempDir> {
        let mut b = tempfile::Builder::new();
        b.prefix("do-codecs-");
        match &self.scratch_dir {
            Some(d) => b.tempdir_in(d),
            None => b.tempdir(),
        }
        .map_err(|e| DoError::io(format!("could not create a scratch directory: {e}")))
    }
}

/// True if `p` names an existing regular file.
pub fn exists(p: &Path) -> bool {
    p.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_registered_directory_is_preferred_over_the_environment() {
        // The bug this pins: `DO_NATIVE_DIR` used to be consulted first, so a process
        // started with an explicit `--native` but no environment variable reported libjxl
        // unavailable, and one started with *both* would have resolved the wrong bundle.
        let installed = Path::new("C:/Program Files/DetailOriented/native");
        let from_env = PathBuf::from("D:/repo/native/win-x64/bin");
        assert_eq!(
            preferred_native_dir(Some(installed), Some(from_env.clone())).unwrap(),
            installed
        );
        // A flat installed bundle has no `<platform>/bin` suffix to strip, which is why
        // deriving `DO_NATIVE_DIR` from `--native` could never cover this case.
        assert_eq!(
            preferred_native_dir(Some(installed), None).unwrap(),
            installed
        );
        // The environment remains the fallback for a development run.
        assert_eq!(
            preferred_native_dir(None, Some(from_env.clone())).unwrap(),
            from_env
        );
        // Neither source: the caller must get the structured "never registered" error.
        assert!(preferred_native_dir(None, None).is_none());
    }

    #[test]
    fn discovery_answers_from_whatever_this_process_registered() {
        // Executed against the real bundle. `REGISTERED` is process-wide and may already
        // be set by another test in this binary; either way, once *something* has
        // registered a directory, discovery must return that same outcome and must not
        // depend on the environment being readable a second time.
        let dir =
            do_vips::default_native_bin_dir().expect("DO_NATIVE_DIR is set by .cargo/config.toml");
        let loaded = ensure_native_loaded(&dir);
        let registered = registered_native_dir().expect("a directory is registered now");
        assert!(
            registered.is_absolute() || registered.as_os_str().is_empty(),
            "{registered:?}"
        );
        let discovered = ensure_native_discovered();
        assert_eq!(
            loaded.is_ok(),
            discovered.is_ok(),
            "discovery disagreed with the registration it should be reusing: \
             {loaded:?} vs {discovered:?}"
        );
    }
}
