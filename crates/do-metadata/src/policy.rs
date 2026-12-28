//! Metadata **policy application**: turn a source metadata bundle plus a
//! [`MetadataPolicy`] into the bundle that will actually be embedded, together with a
//! complete dropped/rewritten-field report.
//!
//! # What this module guarantees
//!
//! * **Structural fields are never treated as privacy data.** Tags that describe the
//!   stored pixels (dimensions, orientation, resolution, colour interpretation) are
//!   regenerated from the *output* geometry by [`crate::exif::write`], never copied.
//!   That is what "rewrite or discard stale dimension/orientation fields" means here.
//! * **No blind thumbnail copy.** An embedded EXIF thumbnail (IFD1) survives only when
//!   the policy keeps [`MetadataGroup::Thumbnail`] *and* the geometry is unchanged.
//!   After any crop/resize/orientation change the old thumbnail is dropped with the
//!   reason recorded; this build never re-renders one.
//! * **Opaque blocks are not carried across transformations.** `MakerNote` is dropped
//!   when the geometry changed, because its contents are undocumented and frequently
//!   contain offsets into the original image.
//! * **ICC is not a privacy policy.** The ICC profile is owned by `ColorSettings`
//!   (`do-color`) and travels through this module untouched; see
//!   `docs/user/metadata-policies.md`.
//! * **Destination reality.** Anything the destination container cannot carry is
//!   dropped with a `destination cannot carry …` reason rather than silently lost.

use crate::container::{destination_supports, kind_name, MetadataBundle};
use crate::exif::{self, ExifRewrite};
use crate::groups::{classify_exif, classify_iptc, classify_xmp, xmp_ns, TagClass};
use crate::iptc;
use crate::xmp;
use do_types::capability::MetadataKind;
use do_types::error::DoResult;
use do_types::format::Format;
use do_types::metadata::{
    MetadataAction, MetadataChange, MetadataGroup, MetadataPolicy, PRIVACY_SAFE_DROPPED,
};
use std::collections::BTreeSet;

/// Every group this build classifies. Used to expand "keep everything but X" policies
/// into an explicit set so the UI and the docs can list exactly what survives.
pub const ALL_GROUPS: &[MetadataGroup] = &[
    MetadataGroup::ExifTechnical,
    MetadataGroup::Timestamps,
    MetadataGroup::CameraMakeModel,
    MetadataGroup::LensInfo,
    MetadataGroup::SerialsAndIds,
    MetadataGroup::Gps,
    MetadataGroup::MakerNote,
    MetadataGroup::Thumbnail,
    MetadataGroup::Attribution,
    MetadataGroup::Descriptive,
    MetadataGroup::EditHistory,
    MetadataGroup::NativeText,
    MetadataGroup::Software,
];

/// The resolved set of groups a policy keeps, before geometry-dependent exclusions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeepSet {
    /// Groups retained.
    pub keep: BTreeSet<MetadataGroup>,
    /// Human-readable policy name for the report reasons.
    pub policy_name: &'static str,
}

impl KeepSet {
    /// True if this group survives the policy itself.
    pub fn allows(&self, g: MetadataGroup) -> bool {
        self.keep.contains(&g)
    }
    /// Groups this policy removes, sorted (for the docs and the UI).
    pub fn dropped_groups(&self) -> Vec<MetadataGroup> {
        ALL_GROUPS
            .iter()
            .copied()
            .filter(|g| !self.keep.contains(g))
            .collect()
    }
}

/// Resolve a policy into an explicit group set.
///
/// This is the single definition used by the pipeline, the docs test and the UI; the
/// prose in `docs/user/metadata-policies.md` is generated from the same lists.
pub fn keep_groups(policy: &MetadataPolicy) -> KeepSet {
    let all = || -> BTreeSet<MetadataGroup> { ALL_GROUPS.iter().copied().collect() };
    match policy {
        MetadataPolicy::PreserveCompatible => KeepSet {
            keep: all(),
            policy_name: "preserve compatible",
        },
        MetadataPolicy::PrivacySafe { drop_timestamps } => {
            let mut keep = all();
            for g in PRIVACY_SAFE_DROPPED {
                keep.remove(g);
            }
            if *drop_timestamps {
                keep.remove(&MetadataGroup::Timestamps);
            }
            KeepSet {
                keep,
                policy_name: "privacy-safe",
            }
        }
        MetadataPolicy::AttributionOnly => KeepSet {
            keep: [MetadataGroup::Attribution].into_iter().collect(),
            policy_name: "attribution only",
        },
        MetadataPolicy::Custom { keep } => KeepSet {
            keep: keep.iter().copied().collect(),
            policy_name: "custom selection",
        },
        MetadataPolicy::StripOptional => KeepSet {
            keep: BTreeSet::new(),
            policy_name: "strip optional",
        },
    }
}

/// Everything the writer needs to know about the *output* image.
#[derive(Debug, Clone, PartialEq)]
pub struct RewriteContext {
    /// Destination container.
    pub dest_format: Format,
    /// Output pixel width after every geometry operation.
    pub out_width: u32,
    /// Output pixel height after every geometry operation.
    pub out_height: u32,
    /// Orientation value to stamp. `Some(1)` once the pixels have been rotated;
    /// `Some(n)` when the tag is preserved instead; `None` to omit the tag.
    pub orientation: Option<u16>,
    /// Resolution to stamp as `(x, y, exif_unit)` where the unit is 2 = inch, 3 = cm.
    /// `None` removes the resolution tags.
    pub resolution: Option<(f64, f64, u16)>,
    /// True when pixels were cropped, resized or rotated. Drives the thumbnail and
    /// maker-note exclusions.
    pub geometry_changed: bool,
}

impl RewriteContext {
    /// A context for an untouched image at the given size.
    pub fn unchanged(dest_format: Format, width: u32, height: u32) -> Self {
        Self {
            dest_format,
            out_width: width,
            out_height: height,
            orientation: None,
            resolution: None,
            geometry_changed: false,
        }
    }
}

/// Result of applying a policy.
#[derive(Debug, Clone, PartialEq)]
pub struct PolicyOutcome {
    /// Bundle to hand to the encoder.
    pub bundle: MetadataBundle,
    /// Complete field-level report.
    pub changes: Vec<MetadataChange>,
}

fn group_survives(keep: &KeepSet, ctx: &RewriteContext, g: MetadataGroup) -> Result<(), String> {
    if !keep.allows(g) {
        return Err(format!("{} policy", keep.policy_name));
    }
    match g {
        MetadataGroup::Thumbnail if ctx.geometry_changed => Err(
            "the embedded thumbnail is stale after the geometry change and is never blindly copied"
                .to_string(),
        ),
        MetadataGroup::MakerNote if ctx.geometry_changed => Err(
            "MakerNote is opaque and may reference the original geometry; it is not carried across a geometry change"
                .to_string(),
        ),
        _ => Ok(()),
    }
}

/// Apply a metadata policy.
///
/// `source` is the bundle read from the input container. The returned bundle contains
/// only what the destination can carry after policy filtering, with structural EXIF
/// fields regenerated from `ctx`.
pub fn apply(
    source: &MetadataBundle,
    policy: &MetadataPolicy,
    ctx: &RewriteContext,
) -> DoResult<PolicyOutcome> {
    let keep = keep_groups(policy);
    let supported = destination_supports(ctx.dest_format);
    let mut changes: Vec<MetadataChange> = Vec::new();
    let mut out = MetadataBundle {
        // ICC is colour management, not a metadata policy decision: carried verbatim.
        icc: source.icc.clone(),
        warnings: source.warnings.clone(),
        ..Default::default()
    };

    // ---- EXIF ---------------------------------------------------------------------
    if let Some(blob) = &source.exif {
        if !supported.contains(&MetadataKind::Exif) {
            changes.push(MetadataChange {
                block: "EXIF".to_string(),
                field: "(whole block)".to_string(),
                action: MetadataAction::Dropped,
                reason: format!("{} cannot carry EXIF", ctx.dest_format.display_name()),
            });
        } else {
            let table = exif::parse(blob)?;
            for w in &table.warnings {
                out.warnings.push(format!("EXIF: {w}"));
            }
            let mut kept_fields: Vec<&exif::ExifField> = Vec::new();
            for f in &table.fields {
                let class = classify_exif(f.ifd, f.tag);
                match class {
                    TagClass::Structural => {
                        if exif::is_rewritten(f.ifd, f.tag) {
                            changes.push(MetadataChange {
                                block: "EXIF".to_string(),
                                field: f.name.clone(),
                                action: MetadataAction::Rewritten,
                                reason: "structural field regenerated from the output image"
                                    .to_string(),
                            });
                        } else {
                            kept_fields.push(f);
                        }
                    }
                    TagClass::Group(g) => match group_survives(&keep, ctx, g) {
                        Ok(()) => kept_fields.push(f),
                        Err(reason) => changes.push(MetadataChange {
                            block: "EXIF".to_string(),
                            field: f.name.clone(),
                            action: MetadataAction::Dropped,
                            reason,
                        }),
                    },
                    TagClass::Unclassified => {
                        // Unknown tags are only carried by the preserve-compatible
                        // policy; every restrictive policy is a *whitelist*, because an
                        // unrecognised tag cannot be shown to be free of identity data.
                        if matches!(policy, MetadataPolicy::PreserveCompatible) {
                            kept_fields.push(f);
                        } else {
                            changes.push(MetadataChange {
                                block: "EXIF".to_string(),
                                field: f.name.clone(),
                                action: MetadataAction::Dropped,
                                reason: format!(
                                    "tag is not classified by this build and the {} policy keeps only known groups",
                                    keep.policy_name
                                ),
                            });
                        }
                    }
                }
            }

            let thumbnail = match (
                &table.thumbnail,
                group_survives(&keep, ctx, MetadataGroup::Thumbnail),
            ) {
                (Some(t), Ok(())) => {
                    changes.push(MetadataChange {
                        block: "EXIF".to_string(),
                        field: "IFD1 thumbnail".to_string(),
                        action: MetadataAction::Kept,
                        reason: "geometry unchanged and the policy keeps thumbnails".to_string(),
                    });
                    Some(t.clone())
                }
                (Some(_), Err(reason)) => {
                    changes.push(MetadataChange {
                        block: "EXIF".to_string(),
                        field: "IFD1 thumbnail".to_string(),
                        action: MetadataAction::Dropped,
                        reason,
                    });
                    None
                }
                (None, _) => None,
            };

            let rewrite = ExifRewrite {
                width: ctx.out_width,
                height: ctx.out_height,
                orientation: ctx.orientation,
                resolution: ctx.resolution,
                thumbnail,
            };
            let bytes = exif::write(&kept_fields, &rewrite)?;
            changes.push(MetadataChange {
                block: "EXIF".to_string(),
                field: "ImageWidth/ImageHeight/PixelXDimension/PixelYDimension".to_string(),
                action: MetadataAction::Rewritten,
                reason: format!("output is {}×{}", ctx.out_width, ctx.out_height),
            });
            if let Some(o) = ctx.orientation {
                changes.push(MetadataChange {
                    block: "EXIF".to_string(),
                    field: "Orientation".to_string(),
                    action: MetadataAction::Rewritten,
                    reason: if o == 1 {
                        "orientation applied to the pixels exactly once".to_string()
                    } else {
                        format!("orientation tag preserved as {o}; pixels untouched")
                    },
                });
            }
            out.exif = Some(bytes);
        }
    }

    // ---- XMP ----------------------------------------------------------------------
    if let Some(blob) = &source.xmp {
        if !supported.contains(&MetadataKind::Xmp) {
            changes.push(MetadataChange {
                block: "XMP".to_string(),
                field: "(whole packet)".to_string(),
                action: MetadataAction::Dropped,
                reason: format!("{} cannot carry XMP", ctx.dest_format.display_name()),
            });
        } else {
            let doc = String::from_utf8_lossy(blob).into_owned();
            let decide = |ns: &str, local: &str| -> xmp::XmpDecision {
                match classify_xmp(ns, local) {
                    TagClass::Structural => xmp::XmpDecision::Keep,
                    TagClass::Group(g) => {
                        if group_survives(&keep, ctx, g).is_ok() {
                            xmp::XmpDecision::Keep
                        } else {
                            xmp::XmpDecision::Drop
                        }
                    }
                    TagClass::Unclassified => {
                        if matches!(policy, MetadataPolicy::PreserveCompatible) {
                            xmp::XmpDecision::Keep
                        } else {
                            xmp::XmpDecision::Drop
                        }
                    }
                }
            };
            // Only *existing* structural properties are restamped. Inventing a
            // tiff:ImageWidth in a packet that never had one would be fabrication.
            let present = xmp::list_properties(&doc);
            let mut rewrites = Vec::new();
            let want = |ns: &str, local: &str, value: String, rw: &mut Vec<xmp::XmpRewrite>| {
                if present.iter().any(|(n, l)| n == ns && l == local) {
                    rw.push(xmp::XmpRewrite {
                        ns: ns.to_string(),
                        local: local.to_string(),
                        value,
                    });
                }
            };
            want(
                xmp_ns::TIFF,
                "ImageWidth",
                ctx.out_width.to_string(),
                &mut rewrites,
            );
            want(
                xmp_ns::TIFF,
                "ImageLength",
                ctx.out_height.to_string(),
                &mut rewrites,
            );
            want(
                xmp_ns::EXIF,
                "PixelXDimension",
                ctx.out_width.to_string(),
                &mut rewrites,
            );
            want(
                xmp_ns::EXIF,
                "PixelYDimension",
                ctx.out_height.to_string(),
                &mut rewrites,
            );
            if let Some(o) = ctx.orientation {
                want(xmp_ns::TIFF, "Orientation", o.to_string(), &mut rewrites);
            }
            let (new_doc, touched) = xmp::edit(&doc, &decide, &rewrites);
            for t in touched {
                changes.push(MetadataChange {
                    block: "XMP".to_string(),
                    field: if t.prefix.is_empty() {
                        t.local.clone()
                    } else {
                        format!("{}:{}", t.prefix, t.local)
                    },
                    action: if t.dropped {
                        MetadataAction::Dropped
                    } else {
                        MetadataAction::Rewritten
                    },
                    reason: if t.dropped {
                        format!("{} policy", keep.policy_name)
                    } else {
                        "structural property regenerated from the output image".to_string()
                    },
                });
            }
            out.xmp = Some(new_doc.into_bytes());
        }
    }

    // ---- IPTC ---------------------------------------------------------------------
    if let Some(blob) = &source.iptc {
        if !supported.contains(&MetadataKind::Iptc) {
            changes.push(MetadataChange {
                block: "IPTC".to_string(),
                field: "(whole block)".to_string(),
                action: MetadataAction::Dropped,
                reason: format!("{} cannot carry IPTC-IIM", ctx.dest_format.display_name()),
            });
        } else {
            let datasets = iptc::parse(blob)?;
            let mut kept = Vec::new();
            for d in datasets {
                let survives = match classify_iptc(d.record, d.dataset) {
                    TagClass::Structural => Ok(()),
                    TagClass::Group(g) => group_survives(&keep, ctx, g),
                    TagClass::Unclassified => {
                        if matches!(policy, MetadataPolicy::PreserveCompatible) {
                            Ok(())
                        } else {
                            Err(format!(
                                "dataset is not classified by this build and the {} policy keeps only known groups",
                                keep.policy_name
                            ))
                        }
                    }
                };
                match survives {
                    Ok(()) => kept.push(d),
                    Err(reason) => changes.push(MetadataChange {
                        block: "IPTC".to_string(),
                        field: d.label(),
                        action: MetadataAction::Dropped,
                        reason,
                    }),
                }
            }
            if kept.is_empty() {
                out.iptc = None;
            } else {
                out.iptc = Some(iptc::write(&kept));
            }
        }
    }

    // ---- format-native text -------------------------------------------------------
    if !source.native_text.is_empty() {
        let allowed = supported.contains(&MetadataKind::NativeText);
        let policy_ok = group_survives(&keep, ctx, MetadataGroup::NativeText);
        for t in &source.native_text {
            let reason = if !allowed {
                Some(format!(
                    "{} cannot carry native text records",
                    ctx.dest_format.display_name()
                ))
            } else {
                policy_ok.clone().err()
            };
            match reason {
                None => out.native_text.push(t.clone()),
                Some(reason) => changes.push(MetadataChange {
                    block: t.kind.clone(),
                    field: t.keyword.clone(),
                    action: MetadataAction::Dropped,
                    reason,
                }),
            }
        }
    }

    // ---- ICC ----------------------------------------------------------------------
    if out.icc.is_some() && !supported.contains(&MetadataKind::Icc) {
        changes.push(MetadataChange {
            block: kind_name(MetadataKind::Icc).to_string(),
            field: "(profile)".to_string(),
            action: MetadataAction::Dropped,
            reason: format!(
                "{} cannot carry an embedded ICC profile",
                ctx.dest_format.display_name()
            ),
        });
        out.icc = None;
    }

    Ok(PolicyOutcome {
        bundle: out,
        changes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::container::NativeText;

    fn ctx(fmt: Format) -> RewriteContext {
        RewriteContext {
            dest_format: fmt,
            out_width: 100,
            out_height: 50,
            orientation: Some(1),
            resolution: Some((300.0, 300.0, 2)),
            geometry_changed: true,
        }
    }

    #[test]
    fn privacy_safe_drops_the_documented_groups() {
        let k = keep_groups(&MetadataPolicy::PrivacySafe {
            drop_timestamps: false,
        });
        for g in PRIVACY_SAFE_DROPPED {
            assert!(!k.allows(*g), "{g:?} must be dropped");
        }
        assert!(k.allows(MetadataGroup::Attribution));
        assert!(k.allows(MetadataGroup::ExifTechnical));
        assert!(k.allows(MetadataGroup::Timestamps));

        let k = keep_groups(&MetadataPolicy::PrivacySafe {
            drop_timestamps: true,
        });
        assert!(!k.allows(MetadataGroup::Timestamps));
    }

    #[test]
    fn attribution_only_keeps_one_group() {
        let k = keep_groups(&MetadataPolicy::AttributionOnly);
        assert_eq!(k.keep.len(), 1);
        assert!(k.allows(MetadataGroup::Attribution));
    }

    #[test]
    fn strip_optional_keeps_nothing() {
        let k = keep_groups(&MetadataPolicy::StripOptional);
        assert!(k.keep.is_empty());
        assert_eq!(k.dropped_groups().len(), ALL_GROUPS.len());
    }

    #[test]
    fn thumbnail_and_makernote_never_survive_a_geometry_change() {
        let k = keep_groups(&MetadataPolicy::PreserveCompatible);
        let c = ctx(Format::Jpeg);
        assert!(group_survives(&k, &c, MetadataGroup::Thumbnail).is_err());
        assert!(group_survives(&k, &c, MetadataGroup::MakerNote).is_err());
        let mut c2 = c.clone();
        c2.geometry_changed = false;
        assert!(group_survives(&k, &c2, MetadataGroup::Thumbnail).is_ok());
        assert!(group_survives(&k, &c2, MetadataGroup::MakerNote).is_ok());
    }

    #[test]
    fn destination_without_exif_reports_the_drop() {
        let src = MetadataBundle {
            exif: Some(b"II*\0\x08\0\0\0\0\0".to_vec()),
            ..Default::default()
        };
        let out = apply(&src, &MetadataPolicy::PreserveCompatible, &ctx(Format::Bmp)).unwrap();
        assert!(out.bundle.exif.is_none());
        assert!(out
            .changes
            .iter()
            .any(|c| c.block == "EXIF" && c.action == MetadataAction::Dropped));
    }

    #[test]
    fn xmp_identity_properties_are_dropped_by_privacy_safe() {
        let doc = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:exif="http://ns.adobe.com/exif/1.0/" dc:rights="Someone" exif:GPSLatitude="1,2.3N"/></rdf:RDF></x:xmpmeta>"#;
        let src = MetadataBundle {
            xmp: Some(doc.as_bytes().to_vec()),
            ..Default::default()
        };
        let out = apply(
            &src,
            &MetadataPolicy::PrivacySafe {
                drop_timestamps: false,
            },
            &ctx(Format::Jpeg),
        )
        .unwrap();
        let new_doc = String::from_utf8(out.bundle.xmp.unwrap()).unwrap();
        assert!(!new_doc.contains("GPSLatitude"), "{new_doc}");
        assert!(new_doc.contains("dc:rights"), "{new_doc}");
    }

    #[test]
    fn native_text_follows_the_policy_and_the_destination() {
        let src = MetadataBundle {
            native_text: vec![NativeText {
                kind: "PNG tEXt".to_string(),
                keyword: "Comment".to_string(),
                text: Some("hi".to_string()),
                raw: b"hi".to_vec(),
            }],
            ..Default::default()
        };
        let kept = apply(&src, &MetadataPolicy::PreserveCompatible, &ctx(Format::Png)).unwrap();
        assert_eq!(kept.bundle.native_text.len(), 1);

        let stripped = apply(&src, &MetadataPolicy::StripOptional, &ctx(Format::Png)).unwrap();
        assert!(stripped.bundle.native_text.is_empty());
        assert_eq!(stripped.changes.len(), 1);

        let no_dest = apply(
            &src,
            &MetadataPolicy::PreserveCompatible,
            &ctx(Format::Webp),
        )
        .unwrap();
        assert!(no_dest.bundle.native_text.is_empty());
    }

    #[test]
    fn icc_is_never_a_privacy_decision() {
        let src = MetadataBundle {
            icc: Some(vec![0u8; 128]),
            ..Default::default()
        };
        let out = apply(&src, &MetadataPolicy::StripOptional, &ctx(Format::Jpeg)).unwrap();
        assert_eq!(out.bundle.icc, Some(vec![0u8; 128]));
    }
}
