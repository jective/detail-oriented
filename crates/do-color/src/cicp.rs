//! CICP (ITU-T H.273 / ISO 23091-2 "coding-independent code points") ↔ ICC mapping and
//! conflict resolution between ICC and non-ICC signalling.
//!
//! Only the code point combinations this build can actually honour are mapped. Anything
//! else is reported as unmapped rather than guessed — inventing a profile for an unknown
//! primaries code would silently misinterpret samples.

use do_types::color::{BuiltinProfile, Cicp, SignalingConflictPolicy};
use do_types::error::{DoError, DoResult, ErrorCode};

/// Colour primaries code points (H.273 Table 2) that this build maps.
pub mod primaries {
    /// BT.709 / sRGB / BT.1361.
    pub const BT709: u8 = 1;
    /// Unspecified.
    pub const UNSPECIFIED: u8 = 2;
    /// BT.601-7 625 (BT.470-6 System B, G) — EBU 3213-E.
    pub const BT470BG: u8 = 5;
    /// BT.601-7 525 / SMPTE 170M.
    pub const SMPTE170M: u8 = 6;
    /// BT.2020 / BT.2100.
    pub const BT2020: u8 = 9;
    /// SMPTE ST 428-1 (XYZ).
    pub const SMPTE428: u8 = 10;
    /// SMPTE RP 431-2 (DCI P3, D60 white).
    pub const SMPTE431: u8 = 11;
    /// SMPTE EG 432-1 (Display P3, D65 white).
    pub const SMPTE432: u8 = 12;
}

/// Transfer characteristics code points (H.273 Table 3) that this build maps.
pub mod transfer {
    /// BT.709 (also used loosely for "gamma 2.2-ish SDR").
    pub const BT709: u8 = 1;
    /// Unspecified.
    pub const UNSPECIFIED: u8 = 2;
    /// Linear.
    pub const LINEAR: u8 = 8;
    /// IEC 61966-2-1 (sRGB / sYCC).
    pub const SRGB: u8 = 13;
    /// BT.2020 10-bit.
    pub const BT2020_10: u8 = 14;
    /// BT.2020 12-bit.
    pub const BT2020_12: u8 = 15;
    /// SMPTE ST 2084 (PQ).
    pub const PQ: u8 = 16;
    /// ARIB STD-B67 (HLG).
    pub const HLG: u8 = 18;
}

/// What a CICP triple means for this pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CicpClass {
    /// An SDR space with a direct built-in equivalent.
    Sdr(BuiltinProfile),
    /// HDR: PQ, Rec.2020 primaries.
    HdrPq,
    /// HDR: HLG, Rec.2020 primaries.
    HdrHlg,
    /// Recognised code points with no built-in equivalent in this build.
    Unmapped,
}

/// Map a CICP triple to a built-in profile (SDR) or an HDR class.
///
/// `matrix` is deliberately ignored for the profile choice: the matrix coefficients describe
/// the YCbCr↔RGB step, which decoders undo before the pipeline sees RGB samples. The
/// full-range flag is likewise a decoder concern. Both are still reported in `ImageInfo`.
pub fn profile_for_cicp(c: Cicp) -> CicpClass {
    match (c.primaries, c.transfer) {
        (primaries::BT2020, transfer::PQ) => CicpClass::HdrPq,
        (primaries::BT2020, transfer::HLG) => CicpClass::HdrHlg,
        (
            primaries::BT2020,
            transfer::BT709 | transfer::BT2020_10 | transfer::BT2020_12 | transfer::SRGB,
        ) => CicpClass::Sdr(BuiltinProfile::Rec2020),
        (primaries::SMPTE432, transfer::SRGB | transfer::BT709) => {
            CicpClass::Sdr(BuiltinProfile::DisplayP3)
        }
        (primaries::BT709, transfer::SRGB | transfer::BT709) => {
            CicpClass::Sdr(BuiltinProfile::Srgb)
        }
        (primaries::BT709, transfer::LINEAR) => CicpClass::Sdr(BuiltinProfile::SrgbLinear),
        // Unspecified primaries with an sRGB transfer is what most JPEG/WebP writers emit
        // when they mean "web sRGB".
        (primaries::UNSPECIFIED, transfer::SRGB) => CicpClass::Sdr(BuiltinProfile::Srgb),
        _ => CicpClass::Unmapped,
    }
}

/// Reverse mapping: the CICP triple this build writes for a built-in profile, if the format
/// can carry colour signalling. `None` means "we will not signal anything for this profile"
/// — an ICC profile is embedded instead.
pub fn cicp_for_profile(p: BuiltinProfile) -> Option<Cicp> {
    let (pr, tr) = match p {
        BuiltinProfile::Srgb => (primaries::BT709, transfer::SRGB),
        BuiltinProfile::SrgbLinear => (primaries::BT709, transfer::LINEAR),
        BuiltinProfile::DisplayP3 => (primaries::SMPTE432, transfer::SRGB),
        BuiltinProfile::Rec2020 => (primaries::BT2020, transfer::SRGB),
        // No standard code points exist for these primaries/TRC pairs.
        BuiltinProfile::ClayRgb1998
        | BuiltinProfile::LargeRgb
        | BuiltinProfile::Gray22
        | BuiltinProfile::GraySrgb
        | BuiltinProfile::LabD50 => return None,
    };
    Some(Cicp {
        primaries: pr,
        transfer: tr,
        matrix: 0, // identity: the pipeline hands encoders RGB, not YCbCr
        full_range: true,
    })
}

/// True if the CICP triple signals HDR transfer characteristics.
pub fn is_hdr_transfer(c: Cicp) -> bool {
    matches!(c.transfer, transfer::PQ | transfer::HLG)
}

/// Outcome of reconciling an embedded ICC profile with non-ICC signalling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalingResolution {
    /// True when ICC bytes should be used as the source interpretation.
    pub use_icc: bool,
    /// Built-in profile chosen from CICP, when CICP won (or when there was no ICC).
    pub from_cicp: Option<BuiltinProfile>,
    /// True if both were present and disagreed.
    pub conflict: bool,
    /// Warnings to surface on the item.
    pub warnings: Vec<String>,
}

/// Reconcile ICC and CICP according to the user's policy.
///
/// A "conflict" is only declared when both are present *and* the CICP triple maps to a
/// built-in whose colour space differs from the ICC profile's, or whose transfer is HDR
/// while the ICC profile is an ordinary SDR matrix-shaper. We cannot compare an arbitrary
/// ICC profile against a code point numerically, so the test is deliberately coarse and the
/// warning says so.
pub fn resolve_signaling(
    icc_space: Option<&str>,
    icc_description: Option<&str>,
    cicp: Option<Cicp>,
    policy: SignalingConflictPolicy,
) -> DoResult<SignalingResolution> {
    let mut out = SignalingResolution {
        use_icc: icc_space.is_some(),
        from_cicp: None,
        conflict: false,
        warnings: Vec::new(),
    };
    let Some(c) = cicp else { return Ok(out) };
    let class = profile_for_cicp(c);
    let cicp_builtin = match class {
        CicpClass::Sdr(b) => Some(b),
        _ => None,
    };
    if icc_space.is_none() {
        out.from_cicp = cicp_builtin;
        out.use_icc = false;
        if class == CicpClass::Unmapped {
            out.warnings.push(format!(
                "colour signalling primaries={} transfer={} matrix={} is recognised but has no profile in this build; the untagged policy applies",
                c.primaries, c.transfer, c.matrix
            ));
        }
        return Ok(out);
    }

    // Both present.
    let icc_is_rgb = icc_space == Some("RGB ");
    let disagrees = match class {
        CicpClass::HdrPq | CicpClass::HdrHlg => true,
        CicpClass::Sdr(_) => !icc_is_rgb,
        CicpClass::Unmapped => false,
    };
    if !disagrees {
        out.warnings.push(format!(
            "file carries both an ICC profile ({}) and colour signalling (primaries={} transfer={}); the ICC profile is used and the signalling is preserved where the destination allows",
            icc_description.unwrap_or("no description"),
            c.primaries,
            c.transfer
        ));
        return Ok(out);
    }

    out.conflict = true;
    match policy {
        SignalingConflictPolicy::PreferIcc => {
            out.use_icc = true;
            out.warnings.push(format!(
                "ICC profile and colour signalling (primaries={} transfer={}) disagree; the ICC profile wins (policy: prefer ICC)",
                c.primaries, c.transfer
            ));
        }
        SignalingConflictPolicy::PreferCicp => {
            out.use_icc = false;
            out.from_cicp = cicp_builtin;
            out.warnings.push(format!(
                "ICC profile and colour signalling (primaries={} transfer={}) disagree; the signalling wins (policy: prefer CICP)",
                c.primaries, c.transfer
            ));
            if cicp_builtin.is_none() {
                out.warnings.push(
                    "the signalled space is HDR or unmapped, so the HDR policy decides how it is rendered".to_string(),
                );
            }
        }
        SignalingConflictPolicy::Fail => {
            return Err(DoError::new(
                ErrorCode::IncompatibleParameters,
                "this file's ICC profile and its colour signalling disagree",
            )
            .with_detail(format!(
                "ICC colour space {:?} ({}), CICP primaries={} transfer={} matrix={} full_range={}",
                icc_space,
                icc_description.unwrap_or("no description"),
                c.primaries,
                c.transfer,
                c.matrix,
                c.full_range
            ))
            .with_suggestion(
                "Choose \"prefer ICC\" or \"prefer colour signalling\" in Colour settings",
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(p: u8, t: u8, m: u8) -> Cicp {
        Cicp {
            primaries: p,
            transfer: t,
            matrix: m,
            full_range: true,
        }
    }

    #[test]
    fn srgb_signalling_maps_regardless_of_matrix() {
        for m in [0u8, 1, 5, 6] {
            assert_eq!(
                profile_for_cicp(c(1, 13, m)),
                CicpClass::Sdr(BuiltinProfile::Srgb),
                "1/13/{m}"
            );
        }
    }

    #[test]
    fn display_p3_and_rec2020_map() {
        assert_eq!(
            profile_for_cicp(c(12, 13, 0)),
            CicpClass::Sdr(BuiltinProfile::DisplayP3)
        );
        assert_eq!(
            profile_for_cicp(c(9, 1, 9)),
            CicpClass::Sdr(BuiltinProfile::Rec2020)
        );
    }

    #[test]
    fn hdr_transfers_are_flagged_not_mapped_to_sdr() {
        assert_eq!(profile_for_cicp(c(9, 16, 9)), CicpClass::HdrPq);
        assert_eq!(profile_for_cicp(c(9, 18, 9)), CicpClass::HdrHlg);
        assert!(is_hdr_transfer(c(9, 16, 9)));
        assert!(is_hdr_transfer(c(9, 18, 9)));
        assert!(!is_hdr_transfer(c(1, 13, 0)));
    }

    #[test]
    fn unknown_code_points_are_unmapped_not_guessed() {
        assert_eq!(profile_for_cicp(c(10, 17, 0)), CicpClass::Unmapped);
        assert_eq!(profile_for_cicp(c(11, 17, 0)), CicpClass::Unmapped);
    }

    #[test]
    fn round_trip_for_mapped_builtins() {
        for p in [
            BuiltinProfile::Srgb,
            BuiltinProfile::SrgbLinear,
            BuiltinProfile::DisplayP3,
            BuiltinProfile::Rec2020,
        ] {
            let cp = cicp_for_profile(p).expect("mapped");
            assert_eq!(profile_for_cicp(cp), CicpClass::Sdr(p), "{p:?}");
        }
        assert!(cicp_for_profile(BuiltinProfile::ClayRgb1998).is_none());
        assert!(cicp_for_profile(BuiltinProfile::LabD50).is_none());
    }

    #[test]
    fn conflict_policies() {
        // ICC present, HDR signalling: a genuine conflict.
        let r = resolve_signaling(
            Some("RGB "),
            Some("sRGB"),
            Some(c(9, 16, 9)),
            SignalingConflictPolicy::PreferIcc,
        )
        .unwrap();
        assert!(r.conflict && r.use_icc);

        let r = resolve_signaling(
            Some("RGB "),
            Some("sRGB"),
            Some(c(9, 16, 9)),
            SignalingConflictPolicy::PreferCicp,
        )
        .unwrap();
        assert!(r.conflict && !r.use_icc && r.from_cicp.is_none());

        let e = resolve_signaling(
            Some("RGB "),
            Some("sRGB"),
            Some(c(9, 16, 9)),
            SignalingConflictPolicy::Fail,
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);

        // No ICC: CICP decides.
        let r = resolve_signaling(
            None,
            None,
            Some(c(12, 13, 0)),
            SignalingConflictPolicy::PreferIcc,
        )
        .unwrap();
        assert!(!r.use_icc);
        assert_eq!(r.from_cicp, Some(BuiltinProfile::DisplayP3));
        assert!(!r.conflict);

        // Agreeing pair: not a conflict, but reported.
        let r = resolve_signaling(
            Some("RGB "),
            Some("sRGB"),
            Some(c(1, 13, 0)),
            SignalingConflictPolicy::Fail,
        )
        .unwrap();
        assert!(!r.conflict && r.use_icc && !r.warnings.is_empty());
    }
}
