//! Where the application finds its worker, its native libraries and its own data.
//!
//! The rule this module exists to enforce: **an installed application resolves everything
//! from its own directory, never from the developer's source tree.** The lookup order is
//! therefore always "next to the executable first", and the `DO_NATIVE_DIR` /
//! `DO_WORKER_EXE` environment overrides are consulted *last* and only ever help a
//! `cargo run` in this repository (they are set by `.cargo/config.toml`).
//!
//! Tauri's sidecar naming complicates the worker lookup: `externalBin` files are staged as
//! `do-worker-<target-triple>.exe` and Tauri strips the triple when it bundles them, so an
//! installed app has `do-worker.exe` beside it while a staged dev tree has both. Both names
//! are checked, by [`do_scheduler::find_worker_exe`].

use do_types::error::{DoError, DoResult, ErrorCode};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

/// Name of the directory holding the bundled native runtime inside the app resources.
pub const NATIVE_RESOURCE_DIR: &str = "native";

/// Environment override for the native directory (development only).
pub const NATIVE_DIR_ENV: &str = "DO_NATIVE_DIR";

/// Environment override for the worker executable (development only).
pub const WORKER_EXE_ENV: &str = "DO_WORKER_EXE";

/// Resolved locations for one application session.
#[derive(Debug, Clone)]
pub struct AppPaths {
    /// Directory the running executable lives in.
    pub exe_dir: PathBuf,
    /// The `do-worker` executable.
    pub worker_exe: PathBuf,
    /// Directory holding libvips and the bundled helper executables — the **bin**
    /// directory of the bundle, which is what `--native`, `do_pipeline::Env::native_dir`
    /// and `do_codecs::CodecContext::native_bin_dir` all mean.
    pub native_dir: PathBuf,
    /// The bundle *root* that [`AppPaths::native_dir`] was resolved from. Equal to
    /// `native_dir` in an installed application, whose bundle is flat; one `<platform>/bin`
    /// above it in a development tree. Passed as `DO_NATIVE_DIR` so
    /// `do_vips::default_native_bin_dir` resolves to the same bin directory.
    pub native_root: PathBuf,
    /// Per-session scratch directory. Owned by the app; workers write only inside it.
    pub scratch_dir: PathBuf,
    /// Root of the app's scratch area (parent of `scratch_dir`), swept at startup.
    pub scratch_root: PathBuf,
    /// Persistent application data (presets, projects, journal).
    pub data_dir: PathBuf,
    /// Persistent application configuration (`settings.json`).
    pub config_dir: PathBuf,
    /// True when the worker or native directory was found through an environment
    /// override rather than beside the executable. Reported in the About panel so a
    /// "works on my machine" build is visible.
    pub using_dev_overrides: bool,
}

fn exe_dir() -> DoResult<PathBuf> {
    let exe = std::env::current_exe()
        .map_err(|e| DoError::io(format!("the application's own path is unreadable: {e}")))?;
    Ok(exe
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from(".")))
}

fn env_dir(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
}

/// Per-platform sub-path of the *development* native bundle that holds the DLLs and helper
/// executables. `scripts/fetch-native.ps1` lays the tree out as `native/<platform>/bin`,
/// and every consumer (`do_vips::default_native_bin_dir`,
/// `do_codecs::CodecContext::native_bin_dir`, `do_pipeline::Env::native_dir`) means that
/// `bin` directory, not the bundle root.
///
/// An *installed* app has no such nesting: `bundle.resources` maps `native/dist/` — the
/// flattened runtime payload — to `<resource dir>/native`, so the resource directory's
/// `native` folder is already the bin directory. [`native_bin_dir`] resolves both.
pub fn platform_bundle_subdir() -> &'static str {
    if cfg!(target_os = "windows") {
        "win-x64"
    } else if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") {
            "mac-arm64"
        } else {
            "mac-x64"
        }
    } else {
        "linux-x64"
    }
}

/// Given a candidate native directory, return the directory that actually holds the
/// libraries.
///
/// A development tree nests one level (`native/win-x64/bin`); an installed tree does not
/// (`<resource dir>/native`). Probing for the nested form first — and only accepting it
/// when it exists — means neither layout has to be configured, and a half-populated tree
/// is not mistaken for the other layout.
pub fn native_bin_dir(candidate: &Path) -> Option<PathBuf> {
    native_dirs(candidate).map(|(bin, _root)| bin)
}

/// As [`native_bin_dir`], but also returning the bundle root the bin directory came from.
pub fn native_dirs(candidate: &Path) -> Option<(PathBuf, PathBuf)> {
    let nested = candidate.join(platform_bundle_subdir()).join("bin");
    if nested.is_dir() {
        return Some((nested, candidate.to_path_buf()));
    }
    if candidate.is_dir() {
        return Some((candidate.to_path_buf(), candidate.to_path_buf()));
    }
    None
}

/// Candidate directories for the native runtime, most-installed first.
fn native_candidates(app: &AppHandle, exe_dir: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    // 1. Installed layout: Tauri unpacks `bundle.resources` under the resource dir.
    if let Ok(res) = app.path().resource_dir() {
        v.push(res.join(NATIVE_RESOURCE_DIR));
    }
    // 2. Portable layout: a `native/` folder beside the executable.
    v.push(exe_dir.join(NATIVE_RESOURCE_DIR));
    v
}

/// Candidate directories for the worker executable, most-installed first.
///
/// The two shapes that exist:
///
/// * **installed** — `do-worker.exe` beside the app executable, because Tauri strips the
///   target triple from an `externalBin` when it bundles it;
/// * **development** — `src-tauri/binaries/do-worker-<triple>.exe`, where
///   `scripts/stage-sidecar.ps1` puts it, plus `target/<profile>/do-worker.exe` where
///   cargo puts it. Under `cargo tauri dev` the app executable is in `target/<profile>`,
///   so the plain name beside it is found first and the staged sidecar is the fallback.
///
/// [`do_scheduler::find_worker_exe`] tries `do-worker-<triple>` then `do-worker` in each
/// directory in turn.
fn worker_candidates(app: &AppHandle, exe_dir: &Path) -> Vec<PathBuf> {
    let mut v = vec![exe_dir.to_path_buf()];
    if let Ok(res) = app.path().resource_dir() {
        v.push(res.clone());
        v.push(res.join("binaries"));
    }
    v.push(exe_dir.join("binaries"));
    // The staged sidecar, for a `cargo tauri dev` / `cargo run` from the repository. This
    // is a *development* location, so finding the worker here sets `using_dev_overrides`.
    if let Some(repo) = repo_root_from_manifest() {
        v.push(repo.join("src-tauri").join("binaries"));
    }
    v
}

/// The repository's `src-tauri` parent, as compiled in. `None` in any build where the
/// manifest directory no longer exists.
///
/// **Debug builds only.** In a release build the manifest directory never exists on the
/// machine the app is installed on, so this could only ever return `None` — but `env!` would
/// still bake the build machine's absolute path into the shipped binary as a string literal.
/// `scripts/release/smoke-check.ps1` rejects build-machine paths in the bundle, and shipping
/// one hands the builder's directory layout and user name to everyone who installs the
/// product. The release build therefore has no such literal at all.
#[cfg(debug_assertions)]
fn repo_root_from_manifest() -> Option<PathBuf> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo = manifest.parent()?;
    repo.is_dir().then(|| repo.to_path_buf())
}

/// Release builds have no compiled-in repository path — see the debug counterpart.
#[cfg(not(debug_assertions))]
fn repo_root_from_manifest() -> Option<PathBuf> {
    None
}

impl AppPaths {
    /// Resolve every location for this session and create the directories the app owns.
    ///
    /// `session` is a per-launch identifier; the scratch directory is named after it so two
    /// running copies never share artifacts and a crashed copy's leftovers are
    /// distinguishable from a live one's.
    pub fn resolve(app: &AppHandle, session: &str) -> DoResult<AppPaths> {
        let exe_dir = exe_dir()?;
        let mut using_dev_overrides = false;

        // ---- native runtime -------------------------------------------------------------
        //
        // `native_dir` is the **bin directory** of the bundle, which is what
        // `do_pipeline::Env::native_dir` and `do_codecs::CodecContext::native_bin_dir`
        // both mean. `native_bin_dir` resolves the development layout's extra
        // `<platform>/bin` nesting and the installed layout's absence of it.
        let (native_dir, native_root) = native_candidates(app, &exe_dir)
            .into_iter()
            .find_map(|p| native_dirs(&p))
            .or_else(|| {
                let o = env_dir(NATIVE_DIR_ENV).and_then(|p| native_dirs(&p));
                if o.is_some() {
                    using_dev_overrides = true;
                }
                o
            })
            .ok_or_else(|| {
                DoError::new(
                    ErrorCode::Internal,
                    "The bundled image libraries are missing from this installation",
                )
                .with_detail(format!(
                    "no `{NATIVE_RESOURCE_DIR}` directory beside {} or in the resource dir",
                    exe_dir.display()
                ))
                .with_suggestion("Reinstall the application.")
            })?;

        // ---- worker ---------------------------------------------------------------------
        let triple = option_env!("TAURI_ENV_TARGET_TRIPLE").or(option_env!("TARGET"));
        let installed_worker_dirs = worker_candidates(app, &exe_dir);
        let worker_exe = do_scheduler::find_worker_exe(&installed_worker_dirs, triple)
            .inspect(|found| {
                // Finding the worker in the repository's staging directory is a
                // development build, and the About panel says so.
                if let Some(repo) = repo_root_from_manifest() {
                    if found.starts_with(repo.join("src-tauri")) {
                        using_dev_overrides = true;
                    }
                }
            })
            .or_else(|| {
                let o = std::env::var_os(WORKER_EXE_ENV)
                    .map(PathBuf::from)
                    .filter(|p| p.is_file());
                if o.is_some() {
                    using_dev_overrides = true;
                }
                o
            })
            .ok_or_else(|| {
                DoError::new(
                    ErrorCode::WorkerCrashed,
                    "The image worker is missing from this installation",
                )
                .with_detail(format!(
                    "no do-worker executable beside {}",
                    exe_dir.display()
                ))
                .with_suggestion("Reinstall the application.")
            })?;

        // ---- app-owned directories ------------------------------------------------------
        let data_dir = app
            .path()
            .app_data_dir()
            .map_err(|e| DoError::io(format!("the application data directory is unusable: {e}")))?;
        let config_dir = app.path().app_config_dir().map_err(|e| {
            DoError::io(format!("the application config directory is unusable: {e}"))
        })?;
        let scratch_root = app
            .path()
            .app_cache_dir()
            .map_err(|e| DoError::io(format!("the application cache directory is unusable: {e}")))?
            .join("scratch");
        let scratch_dir = scratch_root.join(session);

        for d in [&data_dir, &config_dir, &scratch_dir] {
            std::fs::create_dir_all(d)
                .map_err(|e| DoError::io(format!("cannot create {}: {e}", d.display())))?;
        }

        Ok(AppPaths {
            exe_dir,
            worker_exe,
            native_dir,
            native_root,
            scratch_dir,
            scratch_root,
            data_dir,
            config_dir,
            using_dev_overrides,
        })
    }

    /// Path of the persisted application settings file.
    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }

    /// Path of the batch journal database.
    pub fn journal_file(&self) -> PathBuf {
        self.data_dir.join("batches.sqlite")
    }

    /// Extra environment handed to every worker process.
    ///
    /// A worker resolves its own libvips through `--native`, but the loader also needs the
    /// directory on `PATH` on Windows for the transitive DLL dependencies of the modules
    /// libvips itself dlopens. Passing it explicitly (rather than mutating this process's
    /// environment) keeps spawning free of global state.
    pub fn worker_env(&self) -> Vec<(String, String)> {
        let mut env = vec![(
            // The *root*, not the bin directory: `do_vips::default_native_bin_dir` appends
            // `<platform>/bin` to whatever this names.
            NATIVE_DIR_ENV.to_string(),
            self.native_root.display().to_string(),
        )];
        if cfg!(windows) {
            let existing = std::env::var("PATH").unwrap_or_default();
            env.push((
                "PATH".to_string(),
                format!("{};{existing}", self.native_dir.display()),
            ));
        }
        env
    }

    /// Remove scratch directories left by sessions that are no longer running.
    ///
    /// Only whole session directories other than this session's are removed, and only if
    /// they are directories directly under the scratch root. Anything unexpected is left
    /// alone and logged rather than deleted.
    pub fn sweep_old_sessions(&self) -> usize {
        let Ok(entries) = std::fs::read_dir(&self.scratch_root) else {
            return 0;
        };
        let mut removed = 0;
        for e in entries.flatten() {
            let p = e.path();
            if p == self.scratch_dir || !p.is_dir() {
                continue;
            }
            match std::fs::remove_dir_all(&p) {
                Ok(()) => removed += 1,
                Err(err) => tracing::warn!(
                    path = %p.display(),
                    error = %err,
                    "a previous session's scratch directory could not be removed; it is still in use or locked"
                ),
            }
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The development tree that `scripts/fetch-native.ps1` produces.
    fn dev_bundle(root: &Path) -> PathBuf {
        let bin = root
            .join(NATIVE_RESOURCE_DIR)
            .join(platform_bundle_subdir())
            .join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("libvips-42.dll"), b"not really a dll").unwrap();
        bin
    }

    /// The installed tree that `bundle.resources` produces: `native/dist/` flattened into
    /// `<resource dir>/native`, with no platform nesting.
    fn installed_bundle(resource_dir: &Path) -> PathBuf {
        let dir = resource_dir.join(NATIVE_RESOURCE_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("libvips-42.dll"), b"not really a dll").unwrap();
        dir
    }

    #[test]
    fn a_development_bundle_resolves_to_the_platform_bin_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let expected = dev_bundle(tmp.path());
        // The candidate handed in is the bundle *root*, exactly what `DO_NATIVE_DIR` names.
        let got = native_bin_dir(&tmp.path().join(NATIVE_RESOURCE_DIR)).unwrap();
        assert_eq!(got, expected);
        assert!(got.ends_with(Path::new(platform_bundle_subdir()).join("bin")));
    }

    #[test]
    fn an_installed_bundle_is_already_the_bin_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let expected = installed_bundle(tmp.path());
        let got = native_bin_dir(&expected).unwrap();
        assert_eq!(got, expected);
    }

    #[test]
    fn a_missing_bundle_resolves_to_nothing_rather_than_a_plausible_guess() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(native_bin_dir(&tmp.path().join("nowhere")), None);
    }

    #[test]
    fn a_bundle_root_without_the_platform_directory_is_not_promoted_to_the_nested_form() {
        // A root that exists but has no `<platform>/bin` is used as-is: that is the
        // installed shape. What must never happen is returning a `<platform>/bin` path
        // that does not exist, because every consumer would then report every engine
        // missing with no indication why.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join(NATIVE_RESOURCE_DIR);
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(native_bin_dir(&root), Some(root.clone()));
        assert!(!root.join(platform_bundle_subdir()).join("bin").exists());
    }

    /// The sidecar lookup itself lives in `do_scheduler::find_worker_exe`; what this test
    /// pins is that both **names** the two layouts produce are found, from the directories
    /// [`worker_candidates`] offers.
    #[test]
    fn both_the_installed_and_the_staged_worker_names_are_found() {
        let tmp = tempfile::tempdir().unwrap();
        let triple = "x86_64-pc-windows-msvc";
        let ext = if cfg!(windows) { ".exe" } else { "" };

        // Installed: `do-worker.exe` beside the app executable.
        let installed = tmp.path().join("installed");
        std::fs::create_dir_all(&installed).unwrap();
        let plain = installed.join(format!("do-worker{ext}"));
        std::fs::write(&plain, b"exe").unwrap();
        assert_eq!(
            do_scheduler::find_worker_exe(std::slice::from_ref(&installed), Some(triple)),
            Some(plain)
        );

        // Development: `src-tauri/binaries/do-worker-<triple>.exe`.
        let staged = tmp.path().join("src-tauri").join("binaries");
        std::fs::create_dir_all(&staged).unwrap();
        let triple_named = staged.join(format!("do-worker-{triple}{ext}"));
        std::fs::write(&triple_named, b"exe").unwrap();
        assert_eq!(
            do_scheduler::find_worker_exe(std::slice::from_ref(&staged), Some(triple)),
            Some(triple_named.clone())
        );

        // The triple-named form wins when both are present in the same directory, because
        // a staged tree can hold a stale plain copy from an earlier `cargo build`.
        std::fs::write(staged.join(format!("do-worker{ext}")), b"exe").unwrap();
        assert_eq!(
            do_scheduler::find_worker_exe(std::slice::from_ref(&staged), Some(triple)),
            Some(triple_named)
        );
    }

    #[test]
    fn an_empty_directory_yields_no_worker_instead_of_a_path_that_does_not_exist() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(
            do_scheduler::find_worker_exe(&[tmp.path().to_path_buf()], Some("x86_64-unknown")),
            None
        );
    }

    fn fake_paths(tmp: &Path) -> AppPaths {
        AppPaths {
            exe_dir: tmp.join("app"),
            worker_exe: tmp.join("app").join("do-worker"),
            native_dir: tmp.join("app").join("native"),
            native_root: tmp.join("app").join("native"),
            scratch_dir: tmp.join("cache").join("scratch").join("s1"),
            scratch_root: tmp.join("cache").join("scratch"),
            data_dir: tmp.join("data"),
            config_dir: tmp.join("config"),
            using_dev_overrides: false,
        }
    }

    #[test]
    fn worker_env_puts_the_native_directory_first_on_path() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = fake_paths(tmp.path());
        let env = paths.worker_env();
        let native = env
            .iter()
            .find(|(k, _)| k == NATIVE_DIR_ENV)
            .expect("DO_NATIVE_DIR is passed to every worker");
        assert_eq!(native.1, paths.native_root.display().to_string());
        if cfg!(windows) {
            let path = env
                .iter()
                .find(|(k, _)| k == "PATH")
                .expect("PATH is extended on Windows");
            assert!(
                path.1.starts_with(&paths.native_dir.display().to_string()),
                "the bundle must come first so the modules libvips dlopens resolve to the \
                 bundled copies of their dependencies: {}",
                path.1
            );
        }
    }

    #[test]
    fn sweeping_removes_other_sessions_and_keeps_this_one() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("scratch");
        let mine = root.join("session-mine");
        let theirs = root.join("session-theirs");
        std::fs::create_dir_all(&mine).unwrap();
        std::fs::create_dir_all(&theirs).unwrap();
        std::fs::write(theirs.join("preview.rgba"), b"stale").unwrap();
        // A stray file directly under the root is left alone rather than deleted.
        std::fs::write(root.join("not-a-session.txt"), b"x").unwrap();

        let mut paths = fake_paths(tmp.path());
        paths.scratch_dir = mine.clone();
        paths.scratch_root = root.clone();

        assert_eq!(paths.sweep_old_sessions(), 1);
        assert!(mine.is_dir());
        assert!(!theirs.exists());
        assert!(root.join("not-a-session.txt").is_file());
    }

    #[test]
    fn the_data_and_config_file_names_are_stable() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = fake_paths(tmp.path());
        assert!(paths.settings_file().ends_with("settings.json"));
        assert!(paths.journal_file().ends_with("batches.sqlite"));
    }
    #[test]
    fn the_native_root_and_bin_directory_are_reported_separately_for_both_layouts() {
        // Development: the root is one `<platform>/bin` above the bin directory, so
        // `DO_NATIVE_DIR` (which has `<platform>/bin` appended to it by
        // `do_vips::default_native_bin_dir`) resolves back to the same place.
        let tmp = tempfile::tempdir().unwrap();
        let bin = dev_bundle(tmp.path());
        let root = tmp.path().join(NATIVE_RESOURCE_DIR);
        assert_eq!(native_dirs(&root), Some((bin.clone(), root.clone())));
        assert_eq!(root.join(platform_bundle_subdir()).join("bin"), bin);

        // Installed: the bundle is flat, so root and bin are the same directory.
        let tmp2 = tempfile::tempdir().unwrap();
        let flat = installed_bundle(tmp2.path());
        assert_eq!(native_dirs(&flat), Some((flat.clone(), flat)));
    }
}
