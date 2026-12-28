//! Codec adapters for DetailOriented Pro.
//!
//! # What is here
//!
//! * [`api`] — the stable [`Decoder`]/[`Encoder`] traits, [`EncodeInput`], [`Encoded`] and
//!   [`MetadataBlobs`]. Workstream B builds on these; they change only additively.
//! * [`sniff`] — magic-byte format detection for every [`do_types::format::Format`].
//! * [`helper`] — managed helper-process invocation (argument arrays, no shell, bounded
//!   stderr, kill on cancel/timeout).
//! * [`context`] — where the native bundle is and how helpers are found.
//! * [`limits`] — [`do_types::capability::ResourceLimits`] enforcement, always applied
//!   *before* a pixel buffer is allocated.
//! * `decode_*` / `encode_*` — one module per format family.
//! * [`verify`] — reopen an encoded artifact with an *independent* decoder, and decode at
//!   native precision for sample-exact comparison.
//! * [`registry`] — pick the adapter for a format.
//!
//! # Rules this crate follows
//!
//! * Samples keep **source precision**. Any reduction is an explicit call in [`pixels`]
//!   and is reported in [`api::Encoded::notes`] or [`api::Decoded::notes`].
//! * Multi-frame and multi-page sources are never silently flattened: an encoder that
//!   cannot represent them fails with [`do_types::error::ErrorCode::IncompatibleParameters`].
//! * Every parameter field is used or explicitly rejected. "Quality 100" is never lossless.
//! * `unsafe` appears only in the `ffi_*` modules, each block with a `// SAFETY:` comment.

#![warn(missing_docs)]
#![forbid(clippy::undocumented_unsafe_blocks)]

pub mod api;
pub mod context;
pub mod exif_orientation;
pub mod helper;
pub mod jpeg_header;
pub mod limits;
pub mod pixels;
pub mod png_io;
pub mod sniff;

pub mod ffi_jxl;
pub mod ffi_mozjpeg;
pub mod ffi_webp;

pub mod decode_avif;
pub mod decode_gif;
pub mod decode_heif;
pub mod decode_jpeg;
pub mod decode_jxl;
pub mod decode_png;
pub mod decode_psd;
pub mod decode_simple;
pub mod decode_svg;
pub mod decode_tiff;
pub mod decode_vips_optional;
pub mod decode_webp;

pub mod encode_avif;
pub mod encode_gif;
pub mod encode_heif;
pub mod encode_jpeg;
pub mod encode_jxl;
pub mod encode_png;
pub mod encode_simple;
pub mod encode_tiff;
pub mod encode_webp;

pub mod registry;
pub mod verify;
pub mod vips_util;

pub use api::{
    check_cancel, never_cancel, Decoded, Decoder, EncodeInput, Encoded, Encoder, FrameSelection,
    MetadataBlobs,
};
pub use context::{ensure_native_loaded, helpers, CodecContext};
pub use sniff::sniff;

/// Resolved versions of the pure-Rust codec crates linked into this build.
///
/// There is no runtime call that can be made to ask a statically compiled Rust crate its
/// version, and Cargo does not hand a dependency's version to the code that uses it. These
/// constants are therefore read out of the workspace `Cargo.lock` by `build.rs` — the
/// resolver's own record of what was actually linked — so the capability registry reports
/// a fact rather than a number someone typed twice.
pub mod crate_versions {
    /// OxiPNG.
    pub const OXIPNG: &str = env!("DO_DEP_OXIPNG");
    /// libimagequant (`imagequant` crate).
    pub const IMAGEQUANT: &str = env!("DO_DEP_IMAGEQUANT");
    /// `image`.
    pub const IMAGE: &str = env!("DO_DEP_IMAGE");
    /// `png` (PNG and APNG).
    pub const PNG: &str = env!("DO_DEP_PNG");
    /// `gif`.
    pub const GIF: &str = env!("DO_DEP_GIF");
    /// resvg.
    pub const RESVG: &str = env!("DO_DEP_RESVG");
    /// `psd`.
    pub const PSD: &str = env!("DO_DEP_PSD");
    /// jxl-oxide (the independent JPEG XL decoder used by [`crate::verify`]).
    pub const JXL_OXIDE: &str = env!("DO_DEP_JXL_OXIDE");
    /// image-webp (the independent WebP decoder used by [`crate::verify`]).
    pub const IMAGE_WEBP: &str = env!("DO_DEP_IMAGE_WEBP");
    /// `qoi`.
    pub const QOI: &str = env!("DO_DEP_QOI");
    /// `ico`.
    pub const ICO: &str = env!("DO_DEP_ICO");
    /// `tiff` (the independent TIFF decoder used by [`crate::verify`]).
    pub const TIFF: &str = env!("DO_DEP_TIFF");
    /// `mozjpeg` (the safe wrapper; only its constants are used — see ADR 0004).
    pub const MOZJPEG: &str = env!("DO_DEP_MOZJPEG");
    /// `mozjpeg-sys`, which is the MozJPEG library itself, statically linked.
    pub const MOZJPEG_SYS: &str = env!("DO_DEP_MOZJPEG_SYS");
    /// `libwebp-sys`, which is libwebp itself, statically linked.
    pub const LIBWEBP_SYS: &str = env!("DO_DEP_LIBWEBP_SYS");
}

/// Source pins of the native helpers this crate drives that cannot report a version.
///
/// `cjpegli`/`djpegli` have no `--version` flag (google/jpegli publishes no tags), so
/// their only identity is the commit `scripts/native/build-jpegli.ps1` built them from,
/// which `third_party/native-manifest.json` records and `build.rs` bakes in here. Both
/// constants are **empty** when that manifest was not readable at build time, and callers
/// must say so rather than print a placeholder.
pub mod native_pins {
    /// Commit of google/jpegli the bundled helpers were built from, or `""`.
    pub const JPEGLI_COMMIT: &str = env!("DO_JPEGLI_COMMIT");
    /// Author date of [`JPEGLI_COMMIT`] (RFC 3339), or `""`.
    pub const JPEGLI_COMMIT_DATE: &str = env!("DO_JPEGLI_COMMIT_DATE");

    /// The identity string to report for the Jpegli helpers.
    ///
    /// Always labelled as a build pin, never as something the program announced.
    pub fn jpegli_identity() -> String {
        if JPEGLI_COMMIT.is_empty() {
            "no version flag; the build pin was not recorded in this build".to_string()
        } else if JPEGLI_COMMIT_DATE.is_empty() {
            format!("google/jpegli commit {JPEGLI_COMMIT} (build pin; the binaries have no --version flag)")
        } else {
            format!(
                "google/jpegli commit {JPEGLI_COMMIT} of {JPEGLI_COMMIT_DATE} (build pin; \
                 the binaries have no --version flag)"
            )
        }
    }
}

/// BLAKE3 hex digest, used for file/profile/output identity throughout the app.
pub fn digest_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}
