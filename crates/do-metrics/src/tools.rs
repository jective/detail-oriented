//! The libjxl reference metric tools, invoked as managed helper processes.
//!
//! # Which implementation
//!
//! SSIMULACRA2 and Butteraugli are **not** re-implemented here. Both come from the pinned
//! libjxl 0.12.0 reference tools shipped in the native bundle (`ssimulacra2` and
//! `butteraugli_main`). Reimplementing either would make the numbers unverifiable against
//! the reference; delegating makes every score in the app reproducible from a shell with
//! the two PNGs this crate writes.
//!
//! # Version — probed, never hard-coded
//!
//! Neither metric tool accepts `--version`: both print their usage and exit 1 (verified
//! against the shipped binaries). The version is therefore established from the build they
//! came from, and the *source of the answer* is recorded in the string itself:
//!
//! 1. `cjxl --version` from the same `bin/` directory. `cjxl` ships in the **same**
//!    `libjxl-tools` archive as the two metric tools, so its banner — which carries the
//!    build hash — describes them exactly.
//! 2. `third_party/native-manifest.json`, entry `libjxl-tools`, when the process is running
//!    from a development tree. That file is what pinned the download.
//! 3. `<bundle>/licenses/libvips-bundle-versions.json`, key `jxl`. This is a weaker answer
//!    and is labelled as such: it states the libjxl that **libvips** was built against,
//!    which is normally but not necessarily the same build as the tools.
//! 4. Failing all three, the literal `"unknown"`. Never a guessed number.
//!
//! # Invocation
//!
//! Exact executable path plus an argument array through [`crate::proc`]: no shell, bounded
//! stderr, killed on cancellation or timeout.

use crate::proc::{require_tool, tool_path, Invocation, Output};
use do_types::error::{DoError, DoResult, ErrorCode};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// Executable stem of the SSIMULACRA2 tool.
pub const SSIMULACRA2: &str = "ssimulacra2";
/// Executable stem of the Butteraugli tool.
pub const BUTTERAUGLI: &str = "butteraugli_main";
/// Executable stem of the JPEG XL encoder, used only as a version witness.
pub const CJXL: &str = "cjxl";

/// Viewing-condition intensity target passed to Butteraugli, in nits.
///
/// 80 nits is `butteraugli_main`'s own documented default for SDR input ("Intensity target
/// is viewing conditions screen nits, defaults to 80 for SDR input"). It is passed
/// explicitly so the convention is visible in the command line and in the reported
/// `convention` string, rather than inherited silently.
pub const SDR_INTENSITY_TARGET_NITS: u32 = 80;

/// The `p` of the p-norm Butteraugli reports alongside its maximum distance.
///
/// 3 is the value libjxl's own tooling uses when it wants a single number that is less
/// dominated by one worst pixel than the maximum is.
pub const BUTTERAUGLI_PNORM: u32 = 3;

/// The score `ssimulacra2` reports for mathematically identical input, per its own usage
/// text ("100 = mathematically lossless"). Used as the documented maximum, not as a
/// substitute for a measurement.
pub const SSIMULACRA2_MAX: f64 = 100.0;

/// SSIMULACRA2 result.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ssimulacra2 {
    /// Score in `-inf..=100`. Higher is better; 100 = mathematically lossless.
    pub score: f64,
}

/// Butteraugli result.
#[derive(Debug, Clone, PartialEq)]
pub struct Butteraugli {
    /// Maximum distance over the image. Lower is better; 0 = identical.
    pub max_distance: f64,
    /// p-norm of the distance map ([`BUTTERAUGLI_PNORM`]), when the tool reported one.
    pub pnorm: Option<f64>,
    /// Raw per-pixel distance map, when `--rawdistmap` was requested.
    pub distmap: Option<crate::pngio::FloatMap>,
    /// Path of the tool's own false-colour distance map, when `--distmap` was requested.
    pub distmap_png: Option<PathBuf>,
}

/// Resolve the version of the libjxl build the metric tools came from.
///
/// Cached per bundle directory: the answer cannot change while the process runs, and the
/// probe costs a process spawn.
pub fn libjxl_version(native_bin_dir: &Path, cancel: &dyn Fn() -> bool) -> String {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, String>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(map) = cache.lock() {
        if let Some(v) = map.get(native_bin_dir) {
            return v.clone();
        }
    }
    let v = probe_libjxl_version(native_bin_dir, cancel);
    if let Ok(mut map) = cache.lock() {
        map.insert(native_bin_dir.to_path_buf(), v.clone());
    }
    v
}

fn probe_libjxl_version(native_bin_dir: &Path, cancel: &dyn Fn() -> bool) -> String {
    if let Some(v) = version_from_cjxl(native_bin_dir, cancel) {
        return v;
    }
    if let Some(v) = version_from_native_manifest(native_bin_dir) {
        return v;
    }
    if let Some(v) = version_from_bundle_versions(native_bin_dir) {
        return v;
    }
    "libjxl tools, version unknown (the metric tools expose no --version flag and no \
     version witness was found next to them)"
        .to_string()
}

/// `cjxl --version` prints e.g. `cjxl v0.12.0 4128790 [_AVX2_,SSE4,SSE2] {Clang 22.1.3}`.
fn version_from_cjxl(native_bin_dir: &Path, cancel: &dyn Fn() -> bool) -> Option<String> {
    let exe = tool_path(native_bin_dir, CJXL);
    if !exe.is_file() {
        return None;
    }
    let out = Invocation::new(exe, cancel)
        .arg("--version")
        .timeout(Duration::from_secs(20))
        .run()
        .ok()?;
    let line = out.first_line();
    let mut it = line.split_whitespace();
    let _program = it.next()?;
    let ver = it.next()?.trim_start_matches('v');
    if ver.is_empty() || !ver.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let build = it.next().unwrap_or("");
    let build = if build.is_empty() || build.starts_with('[') {
        String::new()
    } else {
        format!("build {build}, ")
    };
    Some(format!(
        "libjxl {ver} tools ({build}from the sibling cjxl --version banner; the metric \
         tools expose no --version flag)"
    ))
}

/// `third_party/native-manifest.json` in a development tree pins the download the tools
/// came from. Walk up from `<...>/native/<triple>/bin` looking for it.
fn version_from_native_manifest(native_bin_dir: &Path) -> Option<String> {
    let mut dir = native_bin_dir;
    for _ in 0..5 {
        dir = dir.parent()?;
        let path = dir.join("third_party").join("native-manifest.json");
        if !path.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&path).ok()?;
        let json: serde_json::Value = serde_json::from_str(&text).ok()?;
        for (_platform, entries) in json.as_object()?.iter() {
            let Some(list) = entries.as_array() else {
                continue;
            };
            for e in list {
                if e.get("id").and_then(|i| i.as_str()) == Some("libjxl-tools") {
                    if let Some(v) = e.get("version").and_then(|v| v.as_str()) {
                        return Some(format!(
                            "libjxl {v} tools (from the libjxl-tools entry in {}; the \
                             metric tools expose no --version flag)",
                            path.display()
                        ));
                    }
                }
            }
        }
    }
    None
}

/// The bundle's own component list. Weaker: it names the libjxl **libvips** links against.
fn version_from_bundle_versions(native_bin_dir: &Path) -> Option<String> {
    let path = native_bin_dir
        .parent()?
        .join("licenses")
        .join("libvips-bundle-versions.json");
    let text = std::fs::read_to_string(&path).ok()?;
    let json: serde_json::Value = serde_json::from_str(&text).ok()?;
    let v = json.get("jxl")?.as_str()?;
    Some(format!(
        "libjxl {v} tools (inferred from the 'jxl' component of {}, which records the \
         libjxl libvips was built against rather than the tools themselves)",
        path.display()
    ))
}

/// Run `ssimulacra2 <original> <distorted>`.
///
/// Argument order matters and is the tool's own: original first, distorted second.
pub fn ssimulacra2(
    native_bin_dir: &Path,
    original: &Path,
    distorted: &Path,
    timeout: Duration,
    cancel: &dyn Fn() -> bool,
) -> DoResult<Ssimulacra2> {
    let exe = require_tool(native_bin_dir, SSIMULACRA2)?;
    let out = Invocation::new(exe, cancel)
        .arg(original)
        .arg(distorted)
        .timeout(timeout)
        .run()?;
    let score = first_float(&out.stdout_text()).ok_or_else(|| parse_error(SSIMULACRA2, &out))?;
    Ok(Ssimulacra2 { score })
}

/// Run `butteraugli_main <reference> <distorted>` with the documented SDR convention.
///
/// * `raw_pfm` adds `--rawdistmap` and the resulting PFM is parsed into
///   [`Butteraugli::distmap`]. That file holds Butteraugli's own per-pixel distances — the
///   only genuine perceptual difference map in this build.
/// * `heatmap_png` adds `--distmap` and the tool's own false-colour rendering is left at
///   that path for the caller to read back.
pub fn butteraugli(
    native_bin_dir: &Path,
    reference: &Path,
    distorted: &Path,
    raw_pfm: Option<&Path>,
    heatmap_png: Option<&Path>,
    timeout: Duration,
    cancel: &dyn Fn() -> bool,
) -> DoResult<Butteraugli> {
    let exe = require_tool(native_bin_dir, BUTTERAUGLI)?;
    let mut inv = Invocation::new(exe, cancel)
        .arg(reference)
        .arg(distorted)
        .arg("--intensity_target")
        .arg(SDR_INTENSITY_TARGET_NITS.to_string())
        .arg("--pnorm")
        .arg(BUTTERAUGLI_PNORM.to_string())
        .timeout(timeout);
    if let Some(p) = heatmap_png {
        inv = inv.arg("--distmap").arg(p);
    }
    if let Some(p) = raw_pfm {
        inv = inv.arg("--rawdistmap").arg(p);
    }
    let out = inv.run()?;
    let text = out.stdout_text();
    let max_distance = first_float(&text).ok_or_else(|| parse_error(BUTTERAUGLI, &out))?;
    let pnorm = parse_pnorm(&text);
    let distmap = match raw_pfm {
        Some(p) => Some(crate::pngio::read_pfm_gray(&read_written(p, BUTTERAUGLI)?)?),
        None => None,
    };
    let distmap_png = match heatmap_png {
        Some(p) if p.is_file() => Some(p.to_path_buf()),
        // The tool reported success but wrote nothing where it was told to: report no map
        // rather than pretending one exists.
        _ => None,
    };
    Ok(Butteraugli {
        max_distance,
        pnorm,
        distmap,
        distmap_png,
    })
}

fn read_written(p: &Path, tool: &str) -> DoResult<Vec<u8>> {
    std::fs::read(p).map_err(|e| {
        DoError::new(
            ErrorCode::HelperFailed,
            format!("{tool} reported success but its distance map could not be read: {e}"),
        )
        .with_detail(p.display().to_string())
    })
}

/// The first line that parses whole as a float. `butteraugli_main` prints the maximum
/// distance on its own line first; `ssimulacra2` prints only the score.
fn first_float(text: &str) -> Option<f64> {
    text.lines()
        .map(str::trim)
        .find_map(|l| l.parse::<f64>().ok())
}

/// `butteraugli_main` prints the p-norm as `3-norm: 0.123456`.
fn parse_pnorm(text: &str) -> Option<f64> {
    let prefix = format!("{BUTTERAUGLI_PNORM}-norm:");
    text.lines()
        .map(str::trim)
        .find_map(|l| l.strip_prefix(prefix.as_str()))
        .and_then(|v| v.trim().parse::<f64>().ok())
}

fn parse_error(tool: &str, out: &Output) -> DoError {
    DoError::new(
        ErrorCode::HelperFailed,
        format!("{tool} exited successfully but printed no score"),
    )
    .with_detail(format!(
        "stdout:\n{}\nstderr:\n{}",
        out.stdout_text().trim(),
        out.stderr_text().trim()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_first_numeric_line() {
        assert_eq!(first_float("76.44884272\n"), Some(76.44884272));
        assert_eq!(first_float("0.0000000000\n3-norm: 0.000000\n"), Some(0.0));
        assert_eq!(first_float("no numbers here\n"), None);
        // A usage dump must not be mistaken for a score.
        assert_eq!(
            first_float("Usage: tool a.png b.png\n  [--pnorm p]\n"),
            None
        );
    }

    #[test]
    fn parses_the_pnorm_line_the_tool_actually_prints() {
        assert_eq!(parse_pnorm("1.5\n3-norm: 0.9871\n"), Some(0.9871));
        assert_eq!(parse_pnorm("1.5\n"), None);
    }

    #[test]
    fn a_missing_tool_is_a_gate_not_a_crash() {
        let dir = tempfile::tempdir().unwrap();
        let e = ssimulacra2(
            dir.path(),
            Path::new("a.png"),
            Path::new("b.png"),
            Duration::from_secs(5),
            &|| false,
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedByEngine);
        assert!(e.detail.unwrap_or_default().contains("ssimulacra2"));

        let e = butteraugli(
            dir.path(),
            Path::new("a.png"),
            Path::new("b.png"),
            None,
            None,
            Duration::from_secs(5),
            &|| false,
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedByEngine);
    }

    /// With no witness at all the version is the honest literal, not a number.
    #[test]
    fn an_unwitnessed_bundle_reports_unknown_rather_than_a_guess() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("native").join("win-x64").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let v = probe_libjxl_version(&bin, &|| false);
        assert!(v.contains("unknown"), "{v}");
        assert!(!v.contains("0.12"), "a version was invented: {v}");
    }

    /// The weakest witness is used, and says which file it came from and what it means.
    #[test]
    fn the_bundle_component_list_is_used_but_labelled_as_indirect() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("win-x64");
        std::fs::create_dir_all(bundle.join("bin")).unwrap();
        std::fs::create_dir_all(bundle.join("licenses")).unwrap();
        std::fs::write(
            bundle.join("licenses").join("libvips-bundle-versions.json"),
            br#"{"jxl":"0.12.0","aom":"3.14.1"}"#,
        )
        .unwrap();
        let v = probe_libjxl_version(&bundle.join("bin"), &|| false);
        assert!(v.starts_with("libjxl 0.12.0 tools"), "{v}");
        assert!(v.contains("rather than the tools themselves"), "{v}");
    }

    /// The pinned download manifest is preferred over the bundle component list.
    #[test]
    fn the_pinned_download_manifest_beats_the_component_list() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("native").join("win-x64").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(root.path().join("native/win-x64/licenses")).unwrap();
        std::fs::write(
            root.path()
                .join("native/win-x64/licenses/libvips-bundle-versions.json"),
            br#"{"jxl":"0.11.0"}"#,
        )
        .unwrap();
        std::fs::create_dir_all(root.path().join("third_party")).unwrap();
        std::fs::write(
            root.path().join("third_party").join("native-manifest.json"),
            br#"{"windows_x64":[{"id":"libjxl-tools","version":"0.12.0"}]}"#,
        )
        .unwrap();
        let v = probe_libjxl_version(&bin, &|| false);
        assert!(v.contains("libjxl 0.12.0 tools"), "{v}");
        assert!(v.contains("libjxl-tools entry"), "{v}");
    }
}
