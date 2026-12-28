//! Two jobs.
//!
//! **1. Make the bundled libjxl a delay-loaded import on MSVC.**
//!
//! `jpegxl-sys` links `jxl.lib`/`jxl_threads.lib`, which are import libraries for
//! `libjxl.dll` and `libjxl_threads.dll` inside `native/win-x64/bin`. With ordinary
//! imports the Windows loader resolves those DLLs *before any Rust code runs*, so the only
//! way to make them findable is to put the bundle directory on `PATH` — which the shipped
//! application cannot rely on, and which a test runner does not do either (the symptom is
//! `STATUS_DLL_NOT_FOUND` before `main`).
//!
//! `/DELAYLOAD` moves the resolution to the first call into the library, which gives
//! `do_codecs::context::ensure_native_loaded` a chance to register the bundle directory
//! (and pre-load the DLLs by absolute path) first. `delayimp.lib` supplies the helper the
//! linker's delay-load thunks call.
//!
//! Cargo applies `rustc-link-arg` to the *link steps of this package* — its tests,
//! examples and binaries. Downstream binaries (`do-worker`, the Tauri app) each need the
//! same three flags in their own build script; see `docs/dev/handoffs.md` under "A —
//! codecs".
//!
//! **2. Record the resolved versions of the pure-Rust codec crates.**
//!
//! The capability registry must report the version of every engine, and for the crates
//! that are statically compiled in there is no runtime call to ask. Cargo does not expose
//! a dependency's version to the code that uses it, so the versions are read here out of
//! the workspace `Cargo.lock` — the resolver's own output, i.e. exactly what was linked —
//! and handed to the crate as environment variables. Nothing is typed twice.
//!
//! The lookup goes through **this package's own dependency list** first, because a lock
//! file can carry two versions of the same crate: `png` appears as both `0.17.16` (pulled
//! in transitively) and `0.18.1` (what `do-codecs` asks for), and the lock records the
//! latter as `"png 0.18.1"` in the `do-codecs` block. Taking the first `[[package]]` block
//! with a matching name reported `0.17.16` — a version this crate does not link — which is
//! exactly the sort of plausible-looking wrong number the brief forbids.
//!
//! **3. Record the source pin of the Jpegli helper.**
//!
//! `cjpegli` and `djpegli` have no `--version` flag: google/jpegli publishes no tags, so
//! the only identity those binaries have is the commit they were built from, which
//! `scripts/native/build-jpegli.ps1` records in `third_party/native-manifest.json`. That
//! commit is baked in here so the capability registry can report it **labelled as a build
//! pin**, not as a version the program announced.

use std::path::{Path, PathBuf};

/// Packages whose resolved version the capability registry reports.
const REPORTED: &[&str] = &[
    "oxipng",
    "imagequant",
    "image",
    "png",
    "gif",
    "resvg",
    "psd",
    "jxl-oxide",
    "image-webp",
    "qoi",
    "ico",
    "tiff",
    "mozjpeg",
    "mozjpeg-sys",
    "libwebp-sys",
];

/// The package whose dependency list disambiguates a duplicated crate name.
const SELF: &str = "do-codecs";

fn main() {
    println!("cargo::rerun-if-changed=build.rs");

    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("windows-msvc") {
        for arg in [
            "/DELAYLOAD:libjxl.dll",
            "/DELAYLOAD:libjxl_threads.dll",
            "delayimp.lib",
        ] {
            println!("cargo::rustc-link-arg={arg}");
        }
    }

    emit_jpegli_pin();

    let lock = workspace_lock();
    println!("cargo::rerun-if-changed={}", lock.display());
    let text = std::fs::read_to_string(&lock)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", lock.display()));
    for name in REPORTED {
        let version = resolved_version(&text, name).unwrap_or_else(|| {
            panic!(
                "{name} is not in {} — is it still a dependency?",
                lock.display()
            )
        });
        println!("cargo::rustc-env={}={version}", env_key(name));
    }
}

/// Read the Jpegli source pin out of `third_party/native-manifest.json`.
///
/// Emits `DO_JPEGLI_COMMIT` and `DO_JPEGLI_COMMIT_DATE`, both empty when the manifest is
/// not present (a source tree without `third_party/`, or a vendored build) — an empty
/// string makes the runtime say "the pin is not recorded in this build" rather than print
/// a stale constant.
///
/// A hand-rolled scan rather than a JSON dependency: build scripts should not drag a
/// parser into the build graph for two fields, and the file is machine-generated with one
/// `"id": "jpegli"` object.
fn emit_jpegli_pin() {
    let manifest = workspace_root().join("third_party/native-manifest.json");
    println!("cargo::rerun-if-changed={}", manifest.display());
    let (mut commit, mut date) = (String::new(), String::new());
    if let Ok(text) = std::fs::read_to_string(&manifest) {
        if let Some(start) = text.find("\"id\": \"jpegli\"") {
            let tail = &text[start..];
            // The object's own fields come before the next object's `"id":`.
            let end = tail[1..]
                .find("\"id\":")
                .map(|i| i + 1)
                .unwrap_or(tail.len());
            let object = &tail[..end];
            commit = json_string_field(object, "commit").unwrap_or_default();
            date = json_string_field(object, "commit_date").unwrap_or_default();
        }
    }
    println!("cargo::rustc-env=DO_JPEGLI_COMMIT={commit}");
    println!("cargo::rustc-env=DO_JPEGLI_COMMIT_DATE={date}");
}

/// The value of `"<name>": "<value>"` in a machine-generated JSON fragment.
fn json_string_field(fragment: &str, name: &str) -> Option<String> {
    let key = format!("\"{name}\":");
    let after = &fragment[fragment.find(&key)? + key.len()..];
    let open = after.find('"')? + 1;
    let rest = &after[open..];
    let close = rest.find('"')?;
    Some(rest[..close].to_string())
}

/// The workspace root, two levels above `crates/do-codecs`.
fn workspace_root() -> PathBuf {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(Path::parent)
        .expect("crates/<pkg> sits two levels below the workspace root")
        .to_path_buf()
}

/// `crates/do-codecs` → the workspace root's `Cargo.lock`.
fn workspace_lock() -> PathBuf {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let root = manifest
        .parent()
        .and_then(Path::parent)
        .expect("crates/<pkg> sits two levels below the workspace root");
    root.join("Cargo.lock")
}

/// Environment variable name for a package, e.g. `jxl-oxide` → `DO_DEP_JXL_OXIDE`.
fn env_key(name: &str) -> String {
    format!("DO_DEP_{}", name.to_uppercase().replace('-', "_"))
}

/// The version of `name` that **this package** links.
///
/// Cargo writes a dependency as `"png 0.18.1"` in the depending package's block whenever
/// the name is ambiguous in the lock, and as plain `"png"` when it is unique. So: look in
/// `do-codecs`' own dependency list first and take the qualified version if there is one;
/// otherwise fall back to the single `[[package]]` block with that name.
fn resolved_version(lock: &str, name: &str) -> Option<String> {
    if let Some(v) = version_from_dependency_list(lock, SELF, name) {
        return Some(v);
    }
    package_version(lock, name)
}

/// The `"<name> <version>"` entry for `dep` inside `package`'s `dependencies` array.
fn version_from_dependency_list(lock: &str, package: &str, dep: &str) -> Option<String> {
    let mut lines = lock.lines();
    while let Some(line) = lines.next() {
        if line.trim() != "[[package]]" {
            continue;
        }
        let mut in_deps = false;
        for line in lines.by_ref() {
            let t = line.trim();
            if t == "[[package]]" {
                break;
            }
            if let Some(v) = t.strip_prefix("name = ") {
                // `name` is the first key of every block, so a mismatch means this is not
                // the package we are looking for and the rest of the block is irrelevant.
                if v.trim().trim_matches('"') != package {
                    break;
                }
            } else if t == "dependencies = [" {
                in_deps = true;
            } else if in_deps {
                if t == "]" {
                    return None;
                }
                let entry = t.trim_end_matches(',').trim_matches('"');
                let mut parts = entry.split(' ');
                if parts.next() == Some(dep) {
                    // `Some(v)` only when the lock qualified the name with a version.
                    return parts.next().map(str::to_string);
                }
            }
        }
    }
    None
}

/// Pull `version` out of the `[[package]]` block whose `name` matches.
///
/// A hand-rolled scan rather than a TOML dependency: build scripts should not drag a
/// parser into the build graph for twelve lines of lookup, and the lock file's shape is
/// stable and machine-generated.
fn package_version(lock: &str, name: &str) -> Option<String> {
    let mut lines = lock.lines();
    while let Some(line) = lines.next() {
        if line.trim() != "[[package]]" {
            continue;
        }
        let mut found_name = false;
        for line in lines.by_ref() {
            let line = line.trim();
            if line.is_empty() || line == "[[package]]" {
                break;
            }
            if let Some(v) = line.strip_prefix("name = ") {
                found_name = v.trim().trim_matches('"') == name;
                if !found_name {
                    break;
                }
            } else if found_name {
                if let Some(v) = line.strip_prefix("version = ") {
                    return Some(v.trim().trim_matches('"').to_string());
                }
            }
        }
    }
    None
}
