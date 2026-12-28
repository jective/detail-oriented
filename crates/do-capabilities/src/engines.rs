//! Runtime engine probes.
//!
//! Each probe answers three questions from the engine itself: is it here, what version is
//! it, and — when it is not here — exactly why. Nothing returns a hard-coded "available".
//!
//! In-process engines are probed by calling into them (`WebPGetEncoderVersion`,
//! `JxlDecoderVersion`, `vips_version`). Helper processes are probed by locating the
//! executable in this installation's bundle directory and running it with a version flag
//! through [`do_codecs::helper::run`]; a helper that is present but will not start is
//! reported as unavailable with the launcher's own message, because a broken helper is not
//! a working capability.

use do_codecs::context::{helpers, CodecContext};
use do_codecs::{ffi_jxl, ffi_mozjpeg, ffi_webp, helper};
use do_types::capability::{EngineInfo, EngineKind};
use do_types::format::EngineId;
use std::path::Path;

/// Resolved versions of the statically compiled Rust codec crates, read out of the
/// workspace lock file by `do-codecs`' build script — the resolver's own record of what
/// was linked, so it cannot drift from the code that is running.
use do_codecs::crate_versions;

/// Probe every engine the application can use.
pub fn probe_engines(ctx: &CodecContext) -> Vec<EngineInfo> {
    let mut v: Vec<EngineInfo> = [
        EngineId::Libvips,
        EngineId::Mozjpeg,
        EngineId::Jpegli,
        EngineId::Oxipng,
        EngineId::Imagequant,
        EngineId::Libwebp,
        EngineId::LibavifTools,
        EngineId::Libjxl,
        EngineId::JxlOxide,
        EngineId::LibheifHelper,
        EngineId::ImageCrate,
        EngineId::PngCrate,
        EngineId::GifCrate,
        EngineId::Resvg,
        EngineId::PsdCrate,
        EngineId::Builtin,
    ]
    .into_iter()
    .map(|id| probe_engine(ctx, id))
    .collect();
    v.sort_by_key(|e| format!("{:?}", e.id));
    v
}

/// Probe one engine.
pub fn probe_engine(ctx: &CodecContext, id: EngineId) -> EngineInfo {
    match id {
        EngineId::Libvips => probe_libvips(ctx),
        EngineId::Mozjpeg => in_process(
            id,
            "MozJPEG",
            "BSD-3-Clause AND IJG AND Zlib",
            Ok(ffi_mozjpeg::version()),
        ),
        EngineId::Libwebp => in_process(
            id,
            "libwebp",
            "BSD-3-Clause",
            Ok(format!(
                "encoder {}, decoder {}, mux {}, demux {}",
                ffi_webp::encoder_version(),
                ffi_webp::decoder_version(),
                ffi_webp::mux_version(),
                ffi_webp::demux_version()
            )),
        ),
        EngineId::Libjxl => probe_libjxl(ctx),
        EngineId::JxlOxide => in_process(
            id,
            "jxl-oxide",
            "BSD-3-Clause",
            Ok(crate_versions::JXL_OXIDE.to_string()),
        ),
        EngineId::Oxipng => in_process(id, "OxiPNG", "MIT", Ok(crate_versions::OXIPNG.to_string())),
        EngineId::Imagequant => in_process(
            id,
            "libimagequant",
            "GPL-3.0-or-later",
            Ok(crate_versions::IMAGEQUANT.to_string()),
        ),
        EngineId::ImageCrate => in_process(
            id,
            "image (BMP/ICO/QOI/PNM/TGA/TIFF readers)",
            "MIT OR Apache-2.0",
            Ok(crate_versions::IMAGE.to_string()),
        ),
        EngineId::PngCrate => in_process(
            id,
            "png (PNG/APNG)",
            "MIT OR Apache-2.0",
            Ok(crate_versions::PNG.to_string()),
        ),
        EngineId::GifCrate => in_process(
            id,
            "gif",
            "MIT OR Apache-2.0",
            Ok(crate_versions::GIF.to_string()),
        ),
        EngineId::Resvg => in_process(
            id,
            "resvg",
            "MPL-2.0",
            Ok(crate_versions::RESVG.to_string()),
        ),
        EngineId::PsdCrate => in_process(
            id,
            "psd",
            "MIT OR Apache-2.0",
            Ok(crate_versions::PSD.to_string()),
        ),
        EngineId::Builtin => in_process(
            id,
            "DetailOriented built-ins",
            "GPL-3.0-or-later",
            Ok(env!("CARGO_PKG_VERSION").to_string()),
        ),
        EngineId::Jpegli => probe_jpegli(ctx),
        EngineId::LibavifTools => helper_engine(
            ctx,
            id,
            "libavif tools (avifenc/avifdec, aom + dav1d)",
            "BSD-2-Clause AND Apache-2.0 AND BSD-3-Clause",
            &[helpers::AVIFENC, helpers::AVIFDEC],
            &["--version"],
        ),
        EngineId::LibheifHelper => helper_engine(
            ctx,
            id,
            "libheif helpers (heif-enc/heif-dec, x265 + libde265)",
            "LGPL-3.0-or-later AND GPL-2.0-or-later",
            &[helpers::HEIF_ENC, helpers::HEIF_DEC],
            &["--version"],
        ),
        EngineId::Ssimulacra2Tool => helper_engine(
            ctx,
            id,
            "ssimulacra2",
            "BSD-3-Clause",
            &[helpers::SSIMULACRA2],
            &["--version"],
        ),
        EngineId::ButteraugliTool => helper_engine(
            ctx,
            id,
            "butteraugli_main",
            "BSD-3-Clause",
            &[helpers::BUTTERAUGLI],
            &["--version"],
        ),
        EngineId::Lcms2 => EngineInfo {
            id,
            name: "LittleCMS 2".to_string(),
            version: String::new(),
            kind: EngineKind::InProcess,
            license: "MIT".to_string(),
            available: false,
            unavailable_reason: Some(
                "colour management is probed by do-color, not by this crate".to_string(),
            ),
            path: None,
        },
    }
}

fn in_process(
    id: EngineId,
    name: &str,
    license: &str,
    version: Result<String, String>,
) -> EngineInfo {
    match version {
        Ok(v) => EngineInfo {
            id,
            name: name.to_string(),
            version: v,
            kind: EngineKind::InProcess,
            license: license.to_string(),
            available: true,
            unavailable_reason: None,
            path: None,
        },
        Err(why) => EngineInfo {
            id,
            name: name.to_string(),
            version: String::new(),
            kind: EngineKind::InProcess,
            license: license.to_string(),
            available: false,
            unavailable_reason: Some(why),
            path: None,
        },
    }
}

/// libvips is loaded from the bundle at runtime; if the load fails, the loader's own
/// message is the reason.
fn probe_libvips(ctx: &CodecContext) -> EngineInfo {
    match ctx.vips() {
        Ok(v) => EngineInfo {
            id: EngineId::Libvips,
            name: "libvips".to_string(),
            version: v.version_string(),
            kind: EngineKind::InProcess,
            license: "LGPL-2.1-or-later".to_string(),
            available: true,
            unavailable_reason: None,
            path: Some(v.library_path().display().to_string()),
        },
        Err(e) => EngineInfo {
            id: EngineId::Libvips,
            name: "libvips".to_string(),
            version: String::new(),
            kind: EngineKind::InProcess,
            license: "LGPL-2.1-or-later".to_string(),
            available: false,
            unavailable_reason: Some(format!("{}: {}", e.message, e.detail.unwrap_or_default())),
            path: Some(ctx.native_bin_dir.display().to_string()),
        },
    }
}

/// libjxl is delay-loaded from the bundle; `decoder_version()` reports `"unavailable"`
/// when the DLL could not be brought in, which is the honest answer here too.
///
/// The version string also records whether *this* build of libjxl can produce JPEG
/// bitstream reconstruction data, because that is the single most consequential thing that
/// varies between libjxl builds and it is probed rather than assumed (see ADR 0004).
fn probe_libjxl(ctx: &CodecContext) -> EngineInfo {
    let _ = ctx.ensure_native();
    let version = ffi_jxl::decoder_version();
    if version == "unavailable" {
        return EngineInfo {
            id: EngineId::Libjxl,
            name: "libjxl".to_string(),
            version: String::new(),
            kind: EngineKind::InProcess,
            license: "BSD-3-Clause".to_string(),
            available: false,
            unavailable_reason: Some(format!(
                "libjxl.dll could not be loaded from {}",
                ctx.native_bin_dir.display()
            )),
            path: Some(ctx.native_bin_dir.display().to_string()),
        };
    }
    let jbrd = if ffi_jxl::supports_jpeg_reconstruction() {
        "with JPEG transcoding"
    } else {
        "without JPEG transcoding (JxlEncoderAddJPEGFrame returns JXL_ENC_ERR_JBRD)"
    };
    EngineInfo {
        id: EngineId::Libjxl,
        name: "libjxl".to_string(),
        version: format!("{version} ({jbrd})"),
        kind: EngineKind::InProcess,
        license: "BSD-3-Clause".to_string(),
        available: true,
        unavailable_reason: None,
        path: Some(ctx.native_bin_dir.join("libjxl.dll").display().to_string()),
    }
}

/// The Jpegli helpers, whose identity is a build pin rather than a version string.
///
/// `cjpegli`/`djpegli` have **no `--version` flag**: google/jpegli publishes no tags or
/// releases, and the compiled binaries answer an unknown argument with their usage banner.
/// Passing that banner off as a version — which an earlier revision of this file did, so
/// the capability matrix read `Usage: …\cjpegli.exe INPUT OUTPUT [OPTIONS...]` under
/// "Version" — is exactly the kind of plausible-looking nonsense the brief forbids.
///
/// So the probe does two separate things:
///
/// 1. **Availability** is established by running `cjpegli -h` and checking the banner
///    contains `Max. butteraugli distance`, the flag that identifies a Jpegli encoder. A
///    binary that is present but will not start, or answers with something else, is
///    reported unavailable with what it actually said.
/// 2. **Identity** is [`do_codecs::native_pins::jpegli_identity`] — the commit
///    `third_party/native-manifest.json` records, labelled as a build pin.
fn probe_jpegli(ctx: &CodecContext) -> EngineInfo {
    const NAME: &str = "Jpegli (cjpegli/djpegli)";
    const LICENSE: &str = "BSD-3-Clause";
    /// A string only a Jpegli encoder's usage banner contains.
    const MARKER: &str = "Max. butteraugli distance";

    let missing: Vec<String> = [helpers::CJPEGLI, helpers::DJPEGLI]
        .iter()
        .filter(|s| ctx.helper(s).is_none())
        .map(|s| ctx.helper_path(s).display().to_string())
        .collect();
    if !missing.is_empty() {
        return EngineInfo {
            id: EngineId::Jpegli,
            name: NAME.to_string(),
            version: String::new(),
            kind: EngineKind::HelperProcess,
            license: LICENSE.to_string(),
            available: false,
            unavailable_reason: Some(format!(
                "helper executable(s) not present in this installation: {}",
                missing.join(", ")
            )),
            path: None,
        };
    }
    let exe = ctx.helper_path(helpers::CJPEGLI);
    let never = || false;
    // `cjpegli -h` exits 0 and writes its usage banner to stdout.
    let banner = helper::HelperSpec::new(&exe, &never)
        .args(["-h"].iter())
        .timeout(std::time::Duration::from_secs(20))
        .run()
        .map(|o| o.stdout_text() + &o.stderr_text());
    let unavailable = |why: String| EngineInfo {
        id: EngineId::Jpegli,
        name: NAME.to_string(),
        version: String::new(),
        kind: EngineKind::HelperProcess,
        license: LICENSE.to_string(),
        available: false,
        unavailable_reason: Some(why),
        path: Some(exe.display().to_string()),
    };
    match banner {
        Err(e) => unavailable(format!("{} would not start: {}", exe.display(), e.message)),
        Ok(text) if !text.contains(MARKER) => unavailable(format!(
            "{} started but its usage banner does not contain '{MARKER}', so it is not the \
             Jpegli encoder this build expects",
            exe.display()
        )),
        Ok(_) => EngineInfo {
            id: EngineId::Jpegli,
            name: NAME.to_string(),
            version: do_codecs::native_pins::jpegli_identity(),
            kind: EngineKind::HelperProcess,
            license: LICENSE.to_string(),
            available: true,
            unavailable_reason: None,
            path: Some(exe.display().to_string()),
        },
    }
}

/// Locate every executable an engine needs and ask the first one for its version.
fn helper_engine(
    ctx: &CodecContext,
    id: EngineId,
    name: &str,
    license: &str,
    stems: &[&str],
    version_args: &[&str],
) -> EngineInfo {
    let missing: Vec<String> = stems
        .iter()
        .filter(|s| ctx.helper(s).is_none())
        .map(|s| ctx.helper_path(s).display().to_string())
        .collect();
    if !missing.is_empty() {
        return EngineInfo {
            id,
            name: name.to_string(),
            version: String::new(),
            kind: EngineKind::HelperProcess,
            license: license.to_string(),
            available: false,
            unavailable_reason: Some(format!(
                "helper executable(s) not present in this installation: {}",
                missing.join(", ")
            )),
            path: None,
        };
    }
    let exe = ctx.helper_path(stems[0]);
    match probe_helper_version(&exe, version_args) {
        Ok(version) => EngineInfo {
            id,
            name: name.to_string(),
            version,
            kind: EngineKind::HelperProcess,
            license: license.to_string(),
            available: true,
            unavailable_reason: None,
            path: Some(exe.display().to_string()),
        },
        Err(why) => EngineInfo {
            id,
            name: name.to_string(),
            version: String::new(),
            kind: EngineKind::HelperProcess,
            license: license.to_string(),
            available: false,
            unavailable_reason: Some(format!(
                "{} is present but did not report a version: {why}",
                exe.display()
            )),
            path: Some(exe.display().to_string()),
        },
    }
}

/// Try each version flag in turn. Some of these tools print their banner on `--version`,
/// some only on `-V`, and some print it on stderr while exiting non-zero; the first flag
/// that yields a line wins, and the last error is reported if none do.
fn probe_helper_version(exe: &Path, args: &[&str]) -> Result<String, String> {
    let mut last = String::new();
    for flag in args.iter().copied().chain(["-V", "--help"]) {
        match helper::probe_version(exe, &[flag]) {
            Ok(v) if !v.trim().is_empty() => return Ok(v.trim().to_string()),
            Ok(_) => last = format!("`{flag}` produced no output"),
            Err(e) => last = format!("`{flag}`: {}", e.message),
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> CodecContext {
        CodecContext::discover().expect("DO_NATIVE_DIR is set by .cargo/config.toml")
    }

    #[test]
    fn libvips_reports_the_version_of_the_library_that_is_loaded() {
        let e = probe_engine(&ctx(), EngineId::Libvips);
        assert!(e.available, "{e:?}");
        // Three dotted components, straight from `vips_version()`.
        assert_eq!(e.version.split('.').count(), 3, "{}", e.version);
        assert!(e.path.is_some());
    }

    #[test]
    fn a_missing_helper_directory_makes_helper_engines_unavailable_with_the_path() {
        let empty = CodecContext::new(std::path::PathBuf::from("Z:/no/such/bundle"));
        for id in [
            EngineId::Jpegli,
            EngineId::LibavifTools,
            EngineId::LibheifHelper,
        ] {
            let e = probe_engine(&empty, id);
            assert!(!e.available, "{id:?} claimed to be available");
            let why = e.unavailable_reason.unwrap();
            assert!(
                why.contains("no/such/bundle") || why.contains("no\\such\\bundle"),
                "{why}"
            );
        }
    }

    #[test]
    fn jpegli_reports_its_build_pin_and_never_a_usage_banner() {
        let e = probe_engine(&ctx(), EngineId::Jpegli);
        if !e.available {
            // The only acceptable unavailable answer names what was looked for.
            let why = e.unavailable_reason.expect("no reason given");
            assert!(why.contains("cjpegli"), "{why}");
            return;
        }
        assert!(
            !e.version.starts_with("Usage"),
            "the usage banner is not a version: {}",
            e.version
        );
        assert!(
            e.version.contains("build pin"),
            "the pin must be labelled as a pin: {}",
            e.version
        );
        if !do_codecs::native_pins::JPEGLI_COMMIT.is_empty() {
            assert!(
                e.version.contains(do_codecs::native_pins::JPEGLI_COMMIT),
                "{}",
                e.version
            );
        }
    }

    #[test]
    fn the_reported_crate_versions_are_the_ones_the_lock_resolved_for_do_codecs() {
        // `png` exists twice in the workspace lock (0.17.16 transitively, 0.18.1 for
        // `do-codecs`). The registry must report the one that is linked.
        let e = probe_engine(&ctx(), EngineId::PngCrate);
        assert_eq!(e.version, crate_versions::PNG);
        assert!(
            e.version.starts_with("0.18."),
            "the png crate version looks like the transitive copy: {}",
            e.version
        );
        let m = probe_engine(&ctx(), EngineId::Mozjpeg);
        assert!(
            m.version.contains(crate_versions::MOZJPEG_SYS),
            "MozJPEG must report mozjpeg-sys' version, not do-codecs': {}",
            m.version
        );
        assert!(
            !m.version.contains("mozjpeg-sys 0.1.0"),
            "0.1.0 is do-codecs' own version: {}",
            m.version
        );
    }

    #[test]
    fn in_process_engines_report_their_real_versions() {
        let c = ctx();
        for id in [
            EngineId::Mozjpeg,
            EngineId::Libwebp,
            EngineId::Oxipng,
            EngineId::PngCrate,
        ] {
            let e = probe_engine(&c, id);
            assert!(e.available, "{id:?}: {e:?}");
            assert!(!e.version.is_empty(), "{id:?} has no version");
        }
    }

    #[test]
    fn libjxl_records_whether_this_build_can_transcode_jpeg() {
        let e = probe_engine(&ctx(), EngineId::Libjxl);
        if e.available {
            assert!(
                e.version.contains("JPEG transcoding"),
                "the probed state of jbrd support must be visible: {}",
                e.version
            );
        } else {
            assert!(e.unavailable_reason.is_some());
        }
    }

    #[test]
    fn probing_every_engine_yields_one_entry_each_with_no_duplicates() {
        let all = probe_engines(&ctx());
        let mut ids: Vec<_> = all.iter().map(|e| format!("{:?}", e.id)).collect();
        ids.sort();
        let before = ids.len();
        ids.dedup();
        assert_eq!(before, ids.len(), "duplicate engine entries");
        assert!(before >= 15, "only {before} engines probed");
    }
}
