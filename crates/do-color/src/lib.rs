//! Colour pipeline: LittleCMS2 transforms, built-in generated profiles, soft proofing,
//! HDR policy and the single display pipeline.
//!
//! # Design
//!
//! * **Profiles are bytes.** Every profile — built-in or user-supplied — is represented by
//!   its ICC byte stream plus a [`do_types::inspect::IccSummary`] (description, class,
//!   colour space, version, parseability, BLAKE3 digest). Built-ins are *generated* at
//!   runtime by LittleCMS from published primaries and tone curves; no vendor ICC file is
//!   ever shipped (see ADR 0002: Adobe profiles are not redistributable).
//! * **One display pipeline.** [`to_display_srgb8`] is the only way pixels reach the
//!   webview. It produces sRGB-tagged 8-bit buffers; the OS/webview applies the monitor
//!   transform, exactly once. See `docs/user/color-and-hdr.md`.
//! * **Assignment vs conversion.** Assignment changes interpretation only; conversion
//!   changes samples. They are separate code paths ([`resolve_source`] vs [`convert`]).
//! * **No `unsafe`.** The `lcms2` safe API covers everything this crate needs; the
//!   workspace rule permits `unsafe` in `do-color/src/lcms.rs` but that file is not
//!   needed and does not exist.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod action;
pub mod cicp;
pub mod convert;
pub mod display;
pub mod hdr;
pub mod lab;
pub mod profiles;
pub mod softproof;

pub use action::{apply_icc_action, IccOutcome};
pub use cicp::{
    cicp_for_profile, is_hdr_transfer, profile_for_cicp, resolve_signaling, CicpClass,
    SignalingResolution,
};
pub use convert::{
    convert, convert_to_precision, convert_with, flatten_alpha, intent_of, ConvertRequest,
    TransformSpec, MAX_TRANSFORM_CHANNELS,
};
pub use display::{
    ensure_rgba8, linear_variant_of, resolve_source, to_display_srgb8, DisplayOutcome,
    DEFAULT_PREVIEW_PEAK_NITS,
};
pub use hdr::{
    cicp_from_icc, detect_hdr, hlg_to_scene_linear, pq_to_nits, tone_map_linear, HdrSignal,
    ToneMapReport, SDR_REFERENCE_NITS,
};
pub use lab::{
    lab_d50_from_srgb8, lab_d65_from_srgb8, linear_to_srgb, srgb8_from_lab_d65, srgb_to_linear,
};
pub use profiles::{builtin_icc, builtin_label, summarize_icc, LoadedProfile, ProfileStore};
pub use softproof::{soft_proof_to_display, SoftProofOutcome};

use do_types::error::{DoError, ErrorCode};

/// Engine version string for cache keys and reports (LittleCMS as linked).
pub fn lcms_version() -> String {
    let v = lcms2::version();
    // cmsGetEncodedCMMversion() returns e.g. 2160 for 2.16.
    format!("lcms2 {}.{}", v / 1000, (v % 1000) / 10)
}

pub(crate) fn cms_err(what: &str, e: lcms2::Error) -> DoError {
    DoError::new(ErrorCode::Internal, format!("LittleCMS could not {what}"))
        .with_detail(format!("{e:?}"))
}
