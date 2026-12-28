//! Applying an [`IccAction`] on the **export** path.
//!
//! This is the counterpart to [`crate::display`], which only ever produces preview
//! pixels. Here the distinction the brief insists on is enforced structurally:
//!
//! * [`IccAction::Assign`] and [`IccAction::Embed`] change *interpretation*. They never
//!   touch a sample, and both refuse to act on data that is already tagged — assigning a
//!   profile over an existing one silently reinterprets the image, which is exactly the
//!   confusion these two actions exist to avoid.
//! * [`IccAction::Convert`] changes *samples*, through LittleCMS, with an explicit intent
//!   and black-point-compensation flag, and reports the [`TransformSpec`] that ran.
//! * [`IccAction::Strip`] removes the tag and leaves samples alone.
//! * [`IccAction::Preserve`] does nothing at all.
//!
//! Nothing here tone-maps: HDR handling is [`crate::hdr`] and is reached only through
//! [`do_types::color::HdrPolicy::ToneMap`].

use crate::convert::{convert_to_precision, ConvertRequest, TransformSpec};
use crate::display::resolve_source;
use crate::profiles::{LoadedProfile, ProfileStore};
use do_raster::{ColorInfo, Raster};
use do_types::color::{ColorSettings, IccAction, ProfileRef, UntaggedRgbPolicy};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::preview::SampleFormat;
use std::sync::Arc;

/// What the ICC action did.
#[derive(Debug, Clone)]
pub struct IccOutcome {
    /// The raster after the action (samples changed only by `Convert`).
    pub raster: Raster,
    /// ICC bytes the encoder should embed, if any.
    pub embed_icc: Option<Vec<u8>>,
    /// Human-readable statement of how the output is to be interpreted.
    pub interpretation: String,
    /// True when samples were transformed.
    pub converted: bool,
    /// The transform that ran, for the cache key and the report.
    pub transform: Option<TransformSpec>,
    /// Honest notes for the change summary.
    pub notes: Vec<String>,
    /// Warnings (unparseable profile, refused conversion, …).
    pub warnings: Vec<String>,
}

fn resolve_ref(
    store: &ProfileStore,
    r: &ProfileRef,
    raster: &Raster,
) -> DoResult<Arc<LoadedProfile>> {
    match r {
        ProfileRef::Builtin { profile } => store.builtin(*profile),
        ProfileRef::UserFile { handle, .. } => store.by_handle(handle).ok_or_else(|| {
            DoError::new(
                ErrorCode::InvalidPersistedData,
                "the selected ICC profile is no longer registered",
            )
            .with_detail(handle.clone())
            .with_suggestion("Re-select the profile in Colour settings")
        }),
        ProfileRef::Embedded => match &raster.color.icc {
            Some(b) => Ok(Arc::new(ProfileStore::embedded(b.clone()))),
            None => Err(DoError::new(
                ErrorCode::IncompatibleParameters,
                "the action refers to the embedded profile but this image has none",
            )),
        },
    }
}

fn describe(p: &LoadedProfile) -> String {
    p.summary.description.clone().unwrap_or_else(|| {
        format!(
            "ICC profile {}",
            &p.summary.digest[..16.min(p.summary.digest.len())]
        )
    })
}

/// True if the raster carries a profile LittleCMS can open.
fn is_tagged(raster: &Raster) -> bool {
    raster
        .color
        .icc
        .as_ref()
        .map(|b| ProfileStore::embedded(b.clone()).summary.parseable)
        .unwrap_or(false)
}

/// Apply the configured ICC action to a raster destined for the encoder.
///
/// `out_format` is the sample format the encoder wants; a conversion goes straight to it
/// so a 16-bit source is never quantised to 8-bit before being colour-managed.
pub fn apply_icc_action(
    store: &ProfileStore,
    raster: &Raster,
    settings: &ColorSettings,
    out_format: SampleFormat,
) -> DoResult<IccOutcome> {
    let mut notes = Vec::new();
    let mut warnings = Vec::new();

    match &settings.icc {
        IccAction::Preserve => {
            let interpretation = match &raster.color.icc {
                Some(b) => format!(
                    "embedded profile preserved: {}",
                    describe(&ProfileStore::embedded(b.clone()))
                ),
                None => "untagged; interpretation unchanged".to_string(),
            };
            Ok(IccOutcome {
                embed_icc: raster.color.icc.clone(),
                raster: raster.clone(),
                interpretation,
                converted: false,
                transform: None,
                notes,
                warnings,
            })
        }

        IccAction::Assign { profile } => {
            if is_tagged(raster) {
                return Err(DoError::new(
                    ErrorCode::IncompatibleParameters,
                    "this image already carries an ICC profile, so a profile cannot be assigned to it",
                )
                .with_detail(
                    "Assignment exists for untagged data. Reinterpreting tagged data would silently change its meaning.",
                )
                .with_suggestion(
                    "Use \"convert to profile\" to change the samples, or \"strip\" first if the embedded profile is wrong",
                ));
            }
            let p = resolve_ref(store, profile, raster)?;
            notes.push(format!(
                "profile assigned without changing samples: {}",
                describe(&p)
            ));
            let mut out = raster.clone();
            out.color = ColorInfo {
                icc: Some(p.icc.clone()),
                // A CICP tag that disagreed with the newly assigned profile would be a
                // second, conflicting statement; the assignment is the authority now.
                cicp: None,
                ..raster.color.clone()
            };
            Ok(IccOutcome {
                embed_icc: Some(p.icc.clone()),
                raster: out,
                interpretation: format!("assigned: {}", describe(&p)),
                converted: false,
                transform: None,
                notes,
                warnings,
            })
        }

        IccAction::Embed { profile } => {
            if is_tagged(raster) {
                return Err(DoError::new(
                    ErrorCode::IncompatibleParameters,
                    "this image already carries an ICC profile; \"embed\" only makes an implied profile explicit",
                )
                .with_suggestion("Use \"preserve\" to keep it, or \"convert\" to change it"));
            }
            let p = resolve_ref(store, profile, raster)?;
            notes.push(format!(
                "implied colour space made explicit by embedding {}",
                describe(&p)
            ));
            let mut out = raster.clone();
            out.color = ColorInfo {
                icc: Some(p.icc.clone()),
                ..raster.color.clone()
            };
            Ok(IccOutcome {
                embed_icc: Some(p.icc.clone()),
                raster: out,
                interpretation: format!("embedded: {}", describe(&p)),
                converted: false,
                transform: None,
                notes,
                warnings,
            })
        }

        IccAction::Strip => {
            notes.push(
                "ICC profile removed; samples unchanged and the output becomes untagged"
                    .to_string(),
            );
            let mut out = raster.clone();
            out.color = ColorInfo {
                icc: None,
                ..raster.color.clone()
            };
            Ok(IccOutcome {
                embed_icc: None,
                raster: out,
                interpretation: "untagged (profile stripped)".to_string(),
                converted: false,
                transform: None,
                notes,
                warnings,
            })
        }

        IccAction::Convert {
            profile,
            intent,
            black_point_compensation,
            embed,
        } => {
            if !is_tagged(raster)
                && settings.untagged_rgb == UntaggedRgbPolicy::RefuseConversion
                && raster.color.cicp.is_none()
            {
                return Err(DoError::new(
                    ErrorCode::IncompatibleParameters,
                    "this image is untagged and the untagged-RGB policy refuses colour conversions",
                )
                .with_suggestion(
                    "Assume sRGB, or select an assumed profile, in Colour settings — or use preserve/strip",
                ));
            }
            let (from, label, mut w) = resolve_source(store, raster, settings)?;
            warnings.append(&mut w);
            let to = resolve_ref(store, profile, raster)?;

            if from.digest() == to.digest() {
                notes.push(format!(
                    "source and destination profiles are identical ({}); no transform run",
                    describe(&to)
                ));
                let mut out = raster.clone();
                if *embed {
                    out.color = ColorInfo {
                        icc: Some(to.icc.clone()),
                        ..raster.color.clone()
                    };
                }
                return Ok(IccOutcome {
                    embed_icc: embed.then(|| to.icc.clone()),
                    raster: out,
                    interpretation: format!("{label} → unchanged"),
                    converted: false,
                    transform: None,
                    notes,
                    warnings,
                });
            }

            let req = ConvertRequest {
                intent: *intent,
                black_point_compensation: *black_point_compensation,
                high_precision: true,
            };
            let (mut out, spec) = convert_to_precision(raster, &from, &to, req, out_format)?;
            out.color = ColorInfo {
                icc: embed.then(|| to.icc.clone()),
                // CICP describing the *source* space would now be wrong, and this build
                // will not guess a CICP triple for an arbitrary destination profile.
                // The pipeline re-derives signalling for the destination container from
                // the profile it actually embeds.
                cicp: None,
                ..raster.color.clone()
            };
            notes.push(format!(
                "samples converted {} → {} ({:?}{})",
                label,
                describe(&to),
                intent,
                if *black_point_compensation {
                    ", black point compensation"
                } else {
                    ""
                }
            ));
            if !*embed {
                warnings.push(
                    "the destination profile is not embedded, so the converted samples will be read as untagged data"
                        .to_string(),
                );
            }
            Ok(IccOutcome {
                embed_icc: embed.then(|| to.icc.clone()),
                raster: out,
                interpretation: format!("{label} → {}", describe(&to)),
                converted: true,
                transform: Some(spec),
                notes,
                warnings,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_raster::Samples;
    use do_types::capability::{PixelModel, SamplePrecision};
    use do_types::color::{BuiltinProfile, RenderingIntent};
    use do_types::inspect::AlphaMode;

    fn gray_raster(icc: Option<Vec<u8>>) -> Raster {
        Raster::new(
            2,
            1,
            3,
            PixelModel::Rgb,
            AlphaMode::None,
            SamplePrecision::Int8,
            Samples::U8(vec![10, 20, 30, 200, 150, 100]),
            ColorInfo {
                icc,
                ..Default::default()
            },
        )
        .unwrap()
    }

    fn srgb_bytes() -> Vec<u8> {
        crate::profiles::builtin_icc(BuiltinProfile::Srgb).unwrap()
    }

    #[test]
    fn assign_refuses_tagged_input_and_keeps_samples_untagged() {
        let store = ProfileStore::new();
        let settings = ColorSettings {
            icc: IccAction::Assign {
                profile: ProfileRef::Builtin {
                    profile: BuiltinProfile::DisplayP3,
                },
            },
            ..Default::default()
        };
        // Tagged: refused.
        let tagged = gray_raster(Some(srgb_bytes()));
        assert!(apply_icc_action(&store, &tagged, &settings, SampleFormat::U8).is_err());

        // Untagged: accepted, samples identical.
        let untagged = gray_raster(None);
        let out = apply_icc_action(&store, &untagged, &settings, SampleFormat::U8).unwrap();
        assert!(!out.converted);
        assert_eq!(out.raster.samples, untagged.samples);
        assert!(out.embed_icc.is_some());
    }

    #[test]
    fn strip_keeps_samples_and_clears_the_tag() {
        let store = ProfileStore::new();
        let settings = ColorSettings {
            icc: IccAction::Strip,
            ..Default::default()
        };
        let r = gray_raster(Some(srgb_bytes()));
        let out = apply_icc_action(&store, &r, &settings, SampleFormat::U8).unwrap();
        assert_eq!(out.raster.samples, r.samples);
        assert!(out.raster.color.icc.is_none());
        assert!(out.embed_icc.is_none());
        assert!(!out.converted);
    }

    #[test]
    fn identical_profiles_do_not_run_a_transform() {
        let store = ProfileStore::new();
        let settings = ColorSettings {
            icc: IccAction::Convert {
                profile: ProfileRef::Builtin {
                    profile: BuiltinProfile::Srgb,
                },
                intent: RenderingIntent::RelativeColorimetric,
                black_point_compensation: true,
                embed: true,
            },
            ..Default::default()
        };
        let r = gray_raster(Some(srgb_bytes()));
        let out = apply_icc_action(&store, &r, &settings, SampleFormat::U8).unwrap();
        assert!(!out.converted);
        assert_eq!(out.raster.samples, r.samples);
    }

    #[test]
    fn convert_changes_samples_and_records_the_transform() {
        let store = ProfileStore::new();
        let settings = ColorSettings {
            icc: IccAction::Convert {
                profile: ProfileRef::Builtin {
                    profile: BuiltinProfile::DisplayP3,
                },
                intent: RenderingIntent::Perceptual,
                black_point_compensation: false,
                embed: true,
            },
            ..Default::default()
        };
        let r = gray_raster(Some(srgb_bytes()));
        let out = apply_icc_action(&store, &r, &settings, SampleFormat::U8).unwrap();
        assert!(out.converted);
        assert_ne!(out.raster.samples, r.samples);
        let spec = out.transform.unwrap();
        assert_eq!(spec.intent, 0, "perceptual is INTENT_PERCEPTUAL = 0");
        assert!(!spec.bpc);
    }

    #[test]
    fn refuse_conversion_policy_blocks_untagged_conversion() {
        let store = ProfileStore::new();
        let settings = ColorSettings {
            icc: IccAction::Convert {
                profile: ProfileRef::Builtin {
                    profile: BuiltinProfile::Srgb,
                },
                intent: RenderingIntent::RelativeColorimetric,
                black_point_compensation: true,
                embed: true,
            },
            untagged_rgb: UntaggedRgbPolicy::RefuseConversion,
            ..Default::default()
        };
        let r = gray_raster(None);
        assert!(apply_icc_action(&store, &r, &settings, SampleFormat::U8).is_err());
    }
}
