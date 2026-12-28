//! HEIC (HEVC-in-HEIF) encoding through the bundled `heif-enc` helper
//! ([`EngineId::LibheifHelper`]).
//!
//! # What this build can actually do
//!
//! `heif-enc --list-encoders` on the bundled libheif 1.23.4 reports exactly one encoder
//! for HEIC — `x265 = x265 HEVC encoder (4.1)` — and **no AVIF encoder plugin at all**.
//! The encoder's own parameter list (`heif-enc -P`) is:
//!
//! ```text
//! quality, default=50, [0;100]
//! lossless, default=false
//! preset, default=slow, { ultrafast,superfast,veryfast,faster,fast,medium,slow,slower,veryslow,placebo }
//! tune, default=ssim, { psnr,ssim,grain,fastdecode }
//! tu-intra-depth, default=2, [1;4]
//! complexity, [0;100]
//! chroma, default=420, { 420,422,444 }
//! ```
//!
//! Those lists are **read at run time**, not hard-coded: every value this adapter sends is
//! checked against what the installed plugin reports, and anything it does not offer is
//! refused with the constraint named. So a future plugin with a different `preset` set
//! cannot be fed a stale value, and a missing parameter is an error rather than a silent
//! no-op.
//!
//! # `HeifParams` → real flags
//!
//! | field | how it is sent |
//! |---|---|
//! | `codec: Hevc` | `--hevc -e x265` |
//! | `codec: Av1` | **rejected** — see below |
//! | `quality` | `-q N` (plugin parameter `quality`, 0–100) |
//! | `lossless` | `-L` (plugin parameter `lossless`) |
//! | `chroma` | `-p chroma=420\|422\|444` |
//! | `bit_depth` | 8 → 8-bit PNG input; 10/12 → 16-bit PNG input plus `-b 10\|12` |
//! | `preset` | `-p preset=…` |
//! | `tune` | `-p tune=…` |
//!
//! **`HeifCodec::Av1` is rejected, not silently re-routed.** AV1 inside a HEIF container is
//! AVIF, which has its own parameter schema ([`do_types::params::AvifParams`]) and its own
//! adapter ([`crate::encode_avif`]); quietly swapping engines would leave the caller's
//! HEIF-specific fields (x265 preset, tune) meaningless. The error names the adapter to
//! use, and this build could not honour the request anyway because libheif here ships no
//! AV1 encoder.
//!
//! # Metadata
//!
//! `heif-enc` has no metadata flags; libheif reads ICC, Exif and XMP out of the **input
//! PNG** (`iCCP`, `eXIf`, `XML:com.adobe.xmp` `iTXt`) and copies them into the HEIF. That
//! is the path used here, and the result is then re-read with `heif-info` so
//! [`Encoded::embedded`] / [`Encoded::not_embedded`] describe what genuinely landed in the
//! file — libpng drops a malformed ICC profile with a warning, and that must not be
//! reported as success.
//!
//! # Lossless
//!
//! `-L` makes libheif encode RGB with `matrix_coefficients=0`; `-q` then has no effect and
//! the chroma parameter is not used. A lossless request is refused unless it can be exact
//! (8-bit samples, `bit_depth` 8, 4:4:4 acknowledged), and the finished file is decoded
//! again with `heif-dec` and compared sample-for-sample. Quality 100 is never lossless.

use crate::api::{
    check_cancel, incompatible, out_of_range, wrong_params, EncodeInput, Encoded, Encoder,
};
use crate::context::{helpers, CodecContext};
use crate::decode_heif::LIBHEIF_LICENSE;
use crate::helper::{probe_version, HelperSpec};
use crate::pixels;
use crate::png_io;
use do_raster::{Raster, Samples};
use do_types::capability::{EngineInfo, EngineKind, MetadataKind, PixelModel, SamplePrecision};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::params::{AvifChroma, EncodeParams, HeifCodec, HeifParams};
use std::ffi::OsString;
use std::path::Path;

/// The `heif-info` helper stem (bundled beside `heif-enc`/`heif-dec`).
pub const HEIF_INFO: &str = "heif-info";

/// What a libheif encoder plugin says one of its parameters accepts.
#[derive(Debug, Clone, PartialEq)]
pub enum ParamKind {
    /// `name, default=false`
    Bool,
    /// `name, default=50, [0;100]`
    Int {
        /// Inclusive minimum.
        min: i64,
        /// Inclusive maximum.
        max: i64,
    },
    /// `name, default=slow, { a,b,c }`
    Enum(Vec<String>),
}

/// One parameter of a libheif encoder plugin, as reported by `heif-enc -P`.
#[derive(Debug, Clone, PartialEq)]
pub struct EncoderParam {
    /// Parameter name as `-p name=value` expects it.
    pub name: String,
    /// Default value, when the plugin states one.
    pub default: Option<String>,
    /// Accepted values.
    pub kind: ParamKind,
}

/// The parameter list of one encoder plugin.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EncoderCapabilities {
    /// Plugin title, e.g. `x265 HEVC encoder (4.1)`.
    pub title: String,
    /// Parameters in the order the plugin lists them.
    pub params: Vec<EncoderParam>,
}

impl EncoderCapabilities {
    /// Look one parameter up by name.
    pub fn get(&self, name: &str) -> Option<&EncoderParam> {
        self.params.iter().find(|p| p.name == name)
    }

    /// Require a parameter, with a gate message naming the plugin.
    pub fn require(&self, name: &str) -> DoResult<&EncoderParam> {
        self.get(name).ok_or_else(|| {
            DoError::new(
                ErrorCode::UnsupportedByEngine,
                format!(
                    "the '{}' encoder plugin has no '{name}' parameter",
                    self.title
                ),
            )
            .with_detail(format!(
                "parameters this plugin reports: {}",
                self.params
                    .iter()
                    .map(|p| p.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        })
    }

    /// Check a value against a parameter's declared domain.
    pub fn check(&self, name: &str, value: &str) -> DoResult<()> {
        let p = self.require(name)?;
        match &p.kind {
            ParamKind::Bool => {
                if !matches!(value, "true" | "false") {
                    return Err(out_of_range(name, value, "true or false"));
                }
            }
            ParamKind::Int { min, max } => {
                let n: i64 = value
                    .parse()
                    .map_err(|_| out_of_range(name, value, &format!("[{min};{max}]")))?;
                if n < *min || n > *max {
                    return Err(out_of_range(name, value, &format!("[{min};{max}]")));
                }
            }
            ParamKind::Enum(values) => {
                if !values.iter().any(|v| v == value) {
                    return Err(out_of_range(name, value, &values.join(", ")));
                }
            }
        }
        Ok(())
    }
}

/// Parse the output of `heif-enc -P`.
pub fn parse_encoder_params(text: &str) -> DoResult<EncoderCapabilities> {
    let mut caps = EncoderCapabilities::default();
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(rest) = t.strip_prefix("Parameters for encoder") {
            caps.title = rest
                .trim()
                .trim_matches(':')
                .trim()
                .trim_matches('`')
                .to_owned();
            continue;
        }
        // `name, default=x, [min;max]` / `name, default=x, { a,b }` / `name, [min;max]`
        let mut parts = t.splitn(2, ',');
        let name = parts.next().unwrap_or_default().trim();
        if name.is_empty() || name.contains(' ') {
            continue;
        }
        let rest = parts.next().unwrap_or("").trim();
        let mut default = None;
        let mut domain = rest;
        if let Some(d) = rest.strip_prefix("default=") {
            match d.find(", ") {
                Some(i) => {
                    default = Some(d[..i].trim().to_owned());
                    domain = d[i + 2..].trim();
                }
                None => {
                    default = Some(d.trim().to_owned());
                    domain = "";
                }
            }
        }
        let kind = if let Some(inner) = domain.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            ParamKind::Enum(
                inner
                    .split(',')
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect(),
            )
        } else if let Some(inner) = domain.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            let (a, b) = inner.split_once(';').ok_or_else(|| {
                DoError::internal(format!("unparseable encoder range '{domain}'"))
            })?;
            ParamKind::Int {
                min: a.trim().parse().unwrap_or(i64::MIN),
                max: b.trim().parse().unwrap_or(i64::MAX),
            }
        } else if matches!(default.as_deref(), Some("true") | Some("false")) {
            ParamKind::Bool
        } else {
            continue;
        };
        caps.params.push(EncoderParam {
            name: name.to_owned(),
            default,
            kind,
        });
    }
    if caps.params.is_empty() {
        return Err(DoError::new(
            ErrorCode::UnsupportedByEngine,
            "heif-enc reported no encoder parameters for this installation",
        )
        .with_detail(text.to_owned()));
    }
    Ok(caps)
}

/// One entry of `heif-enc --list-encoders`.
#[derive(Debug, Clone, PartialEq)]
pub struct ListedEncoder {
    /// Compression family heading, e.g. `HEIC`, `AVIF`, `JPEG`.
    pub family: String,
    /// Encoder id for `-e`, e.g. `x265`.
    pub id: String,
    /// Display name, e.g. `x265 HEVC encoder (4.1)`.
    pub name: String,
    /// True when the tool marked it `[default]`.
    pub is_default: bool,
}

/// Parse `heif-enc --list-encoders`.
pub fn parse_list_encoders(text: &str) -> Vec<ListedEncoder> {
    let mut out = Vec::new();
    let mut family = String::new();
    for line in text.lines() {
        let t = line.trim();
        if let Some(f) = t.strip_suffix(" encoders:") {
            family = f.to_owned();
            continue;
        }
        let Some(entry) = t.strip_prefix("- ") else {
            continue;
        };
        let Some((id, rest)) = entry.split_once('=') else {
            continue;
        };
        let rest = rest.trim();
        let is_default = rest.ends_with("[default]");
        out.push(ListedEncoder {
            family: family.clone(),
            id: id.trim().to_owned(),
            name: rest.trim_end_matches("[default]").trim().to_owned(),
            is_default,
        });
    }
    out
}

/// Chroma value the x265 plugin's `chroma` parameter uses.
pub fn chroma_value(c: AvifChroma) -> Option<&'static str> {
    match c {
        AvifChroma::Yuv444 => Some("444"),
        AvifChroma::Yuv422 => Some("422"),
        AvifChroma::Yuv420 => Some("420"),
        // 4:0:0 is not in the plugin's enum; the caller is told so by name.
        AvifChroma::Yuv400 => None,
    }
}

/// HEIC encoder adapter.
#[derive(Debug, Clone)]
pub struct HeifEncoder {
    ctx: CodecContext,
}

impl HeifEncoder {
    /// Build against an explicit context.
    pub fn new(ctx: CodecContext) -> Self {
        Self { ctx }
    }
    /// Build against the discovered native bundle.
    pub fn discover() -> Self {
        Self::new(CodecContext::discover_or_empty())
    }
    /// The context this adapter uses.
    pub fn context(&self) -> &CodecContext {
        &self.ctx
    }

    /// Encoders this installation's libheif offers, straight from `--list-encoders`.
    pub fn list_encoders(&self) -> DoResult<Vec<ListedEncoder>> {
        let exe = self.ctx.require_helper(helpers::HEIF_ENC)?;
        let never = || false;
        let out = HelperSpec::new(exe, &never)
            .arg("--list-encoders")
            .timeout(self.ctx.helper_timeout)
            .run()?;
        Ok(parse_list_encoders(&format!(
            "{}\n{}",
            out.stdout_text(),
            out.stderr_text()
        )))
    }

    /// The HEIC encoder id this installation would use (`-e`).
    pub fn heic_encoder_id(&self) -> DoResult<String> {
        let list = self.list_encoders()?;
        let heic: Vec<&ListedEncoder> = list.iter().filter(|e| e.family == "HEIC").collect();
        heic.iter()
            .find(|e| e.is_default)
            .or_else(|| heic.first())
            .map(|e| e.id.clone())
            .ok_or_else(|| {
                DoError::new(
                    ErrorCode::UnsupportedByEngine,
                    "this libheif build has no HEIC (HEVC) encoder plugin",
                )
                .with_detail(format!(
                    "heif-enc --list-encoders offered: {}",
                    list.iter()
                        .map(|e| format!("{}/{}", e.family, e.id))
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            })
    }

    /// The parameter list of the compiled HEIC encoder plugin.
    pub fn encoder_capabilities(&self) -> DoResult<EncoderCapabilities> {
        let exe = self.ctx.require_helper(helpers::HEIF_ENC)?;
        let never = || false;
        let out = HelperSpec::new(exe, &never)
            .arg("-P")
            .timeout(self.ctx.helper_timeout)
            .run()?;
        // libheif 1.23.4 prints the parameter list on **stderr**, so both streams are read.
        parse_encoder_params(&format!("{}\n{}", out.stdout_text(), out.stderr_text()))
    }
}

impl Default for HeifEncoder {
    fn default() -> Self {
        Self::discover()
    }
}

/// Widen 8-bit samples to 16-bit (`v * 257`) so a >8-bit encode can be fed a 16-bit PNG.
///
/// This adds no detail and is always reported as a note; it is a representation change,
/// not a quality improvement.
fn widen_to_u16(r: &Raster) -> DoResult<Raster> {
    match &r.samples {
        Samples::U8(v) => {
            let wide: Vec<u16> = v.iter().map(|&s| (s as u16) * 257).collect();
            let mut out = r.clone();
            out.samples = Samples::U16(wide);
            Ok(out)
        }
        Samples::U16(_) => Ok(r.clone()),
        Samples::F32(_) => Err(DoError::new(
            ErrorCode::UnsupportedByFormat,
            "HEIF has no floating-point sample format",
        )),
    }
}

impl HeifEncoder {
    fn prepare_raster(
        &self,
        r: &Raster,
        p: &HeifParams,
        notes: &mut Vec<String>,
    ) -> DoResult<Raster> {
        if r.model == PixelModel::Cmyk {
            return Err(DoError::new(
                ErrorCode::UnsupportedByFormat,
                "HEIF cannot store CMYK samples",
            )
            .with_suggestion("Convert to RGB first, or export TIFF/JPEG for CMYK"));
        }
        if matches!(r.samples, Samples::F32(_)) {
            return Err(DoError::new(
                ErrorCode::UnsupportedByFormat,
                "HEIF has no floating-point sample format",
            )
            .with_suggestion("Convert the float buffer to 8/16-bit explicitly"));
        }
        if p.bit_depth == 8 {
            if matches!(r.samples, Samples::U16(_)) {
                notes.push(
                    "16-bit source samples were quantised to 8 bits because bit_depth 8 was \
                     requested; this is a precision reduction"
                        .to_string(),
                );
                return Ok(r.quantize_u8());
            }
            Ok(r.clone())
        } else {
            if matches!(r.samples, Samples::U8(_)) {
                notes.push(format!(
                    "8-bit source samples were widened to a 16-bit PNG so heif-enc could \
                     encode at {} bits; no detail is added",
                    p.bit_depth
                ));
            }
            widen_to_u16(r)
        }
    }
}

/// Reject any `HeifParams` combination the installed plugin cannot honour.
///
/// `caps` is the plugin's own parameter list, so every rejection names a real constraint.
pub fn validate(
    p: &HeifParams,
    caps: &EncoderCapabilities,
    channels: u8,
    bits: u8,
) -> DoResult<()> {
    if p.codec == HeifCodec::Av1 {
        return Err(incompatible(
            "AV1 inside a HEIF container is AVIF, which this adapter does not encode",
        )
        .with_detail(
            "HeifParams carries x265-specific fields (preset, tune) that mean nothing to an \
             AV1 encoder, so the request is not re-routed silently. This libheif build also \
             lists no AVIF encoder plugin.",
        )
        .with_suggestion("Use the AVIF encoder (EncodeParams::Avif) for AV1 output"));
    }
    if !matches!(p.bit_depth, 8 | 10 | 12) {
        return Err(out_of_range("heif.bit_depth", p.bit_depth, "8, 10 or 12"));
    }
    let Some(chroma) = chroma_value(p.chroma) else {
        return Err(DoError::new(
            ErrorCode::UnsupportedByEngine,
            "4:0:0 (monochrome) is not offered by the compiled x265 plugin",
        )
        .with_detail(format!(
            "the plugin's 'chroma' parameter accepts {}",
            match caps.get("chroma").map(|c| &c.kind) {
                Some(ParamKind::Enum(v)) => v.join(", "),
                _ => "an unknown set".to_string(),
            }
        ))
        .with_suggestion("Choose 4:2:0, 4:2:2 or 4:4:4, or export grayscale as PNG/JPEG"));
    };
    caps.check("chroma", chroma)?;
    caps.check("quality", &p.quality.to_string())?;
    caps.check("preset", &p.preset)?;
    if let Some(t) = &p.tune {
        caps.check("tune", t)?;
    }
    caps.require("lossless")?;

    if p.lossless {
        let mut why: Vec<String> = Vec::new();
        if bits != 8 {
            why.push(format!(
                "the source carries {bits}-bit samples; only 8-bit output is verified exact \
                 on this path"
            ));
        }
        if p.bit_depth != 8 {
            why.push(format!(
                "bit_depth {} was requested; heif-enc derives >8-bit output from a 16-bit \
                 PNG, which is not a sample-exact hand-off",
                p.bit_depth
            ));
        }
        if p.chroma != AvifChroma::Yuv444 {
            why.push(format!(
                "chroma {} was requested, but -L encodes RGB with matrix_coefficients=0 and \
                 ignores the chroma parameter entirely",
                chroma
            ));
        }
        if !why.is_empty() {
            return Err(DoError::new(
                ErrorCode::LosslessContractViolation,
                "lossless HEIC was requested but this combination cannot be sample-exact",
            )
            .with_detail(why.join("; "))
            .with_suggestion(
                "Use 8-bit samples with bit_depth 8 and 4:4:4 (acknowledging that -L stores \
                 RGB), or turn lossless off",
            ));
        }
    }
    if channels == 0 || channels > 4 {
        return Err(incompatible(format!(
            "HEIF stores 1–4 channels; {channels} were supplied"
        )));
    }
    Ok(())
}

impl Encoder for HeifEncoder {
    fn probe(&self) -> EngineInfo {
        let path = self.ctx.helper_path(helpers::HEIF_ENC);
        match self.ctx.helper(helpers::HEIF_ENC) {
            Some(p) => {
                let version =
                    probe_version(&p, &["--version"]).unwrap_or_else(|_| "unknown".to_string());
                let plugin = self
                    .heic_encoder_id()
                    .ok()
                    .map(|id| format!(" (HEIC plugin '{id}')"))
                    .unwrap_or_default();
                EngineInfo {
                    id: EngineId::LibheifHelper,
                    name: format!("libheif helper (heif-enc){plugin}"),
                    version,
                    kind: EngineKind::HelperProcess,
                    license: LIBHEIF_LICENSE.into(),
                    available: true,
                    unavailable_reason: None,
                    path: Some(p.display().to_string()),
                }
            }
            None => EngineInfo {
                id: EngineId::LibheifHelper,
                name: "libheif helper (heif-enc)".into(),
                version: String::new(),
                kind: EngineKind::HelperProcess,
                license: LIBHEIF_LICENSE.into(),
                available: false,
                unavailable_reason: Some(format!(
                    "looked for {}; the bundled libvips heifsave writes AV1 only and cannot \
                     produce HEVC, so there is no fallback",
                    path.display()
                )),
                path: None,
            },
        }
    }

    fn encode(
        &self,
        input: &EncodeInput,
        params: &EncodeParams,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Encoded> {
        let EncodeParams::Heif(p) = params else {
            return Err(wrong_params(Format::Heif));
        };
        check_cancel(cancel)?;
        let r = input.single()?;
        let exe = self.ctx.require_helper(helpers::HEIF_ENC)?;
        let caps = self.encoder_capabilities()?;
        let encoder_id = self.heic_encoder_id()?;
        let bits = match r.samples {
            Samples::U8(_) => 8,
            Samples::U16(_) => 16,
            Samples::F32(_) => 32,
        };
        validate(p, &caps, r.channels, bits)?;

        let mut notes: Vec<String> = Vec::new();
        let staged = self.prepare_raster(r, p, &mut notes)?;

        // --- metadata travels inside the intermediate PNG -------------------------------
        let md = input.metadata;
        let mut encoded = Encoded::default();
        let mut png_opts = png_io::PngWriteOptions {
            icc: md.icc.clone().filter(|b| !b.is_empty()),
            exif: md.exif.clone().filter(|b| !b.is_empty()),
            xmp: md.xmp.clone().filter(|b| !b.is_empty()),
            ..Default::default()
        };
        if let Some(d) = input.density {
            png_opts.density = Some(d);
            notes.push(
                "physical density was written into the intermediate PNG; libheif does not \
                 copy pHYs into the HEIF container, so it survives only inside EXIF"
                    .to_string(),
            );
        }
        if md.iptc.is_some() {
            encoded.refused(
                MetadataKind::Iptc,
                "libheif's PNG reader carries ICC, Exif and XMP only; IPTC-IIM has no route \
                 into the container through heif-enc",
            );
        }
        if !md.native_text.is_empty() {
            encoded.refused(
                MetadataKind::NativeText,
                "HEIF has no format-native text records that heif-enc can write",
            );
        }
        if input.orientation.is_some_and(|o| o.0 != 1) {
            notes.push(format!(
                "orientation {} was not written: heif-enc's --rotate-cw/--flip-* options \
                 rotate the *pixels* rather than tagging the image, which would change the \
                 samples; carry the tag in EXIF instead",
                input.orientation.map(|o| o.0).unwrap_or(1)
            ));
        }

        let dir = self.ctx.temp_dir()?;
        let src_png = dir.path().join("src.png");
        std::fs::write(&src_png, png_io::write(&staged, &png_opts)?)
            .map_err(|e| DoError::io(format!("could not write {}: {e}", src_png.display())))?;
        let out_heic = dir.path().join("out.heic");

        // --- argument array ------------------------------------------------------------
        let mut args: Vec<OsString> = vec!["--hevc".into(), "-e".into(), encoder_id.clone().into()];
        if p.lossless {
            args.push("-L".into());
            notes.push(
                "-L was used: libheif encodes RGB with matrix_coefficients=0, so -q and the \
                 chroma parameter have no effect and were not sent"
                    .to_string(),
            );
        } else {
            args.push("-q".into());
            args.push(p.quality.to_string().into());
            args.push("-p".into());
            args.push(format!("chroma={}", chroma_value(p.chroma).unwrap_or("420")).into());
        }
        if p.bit_depth > 8 {
            args.push("-b".into());
            args.push(p.bit_depth.to_string().into());
        }
        args.push("-p".into());
        args.push(format!("preset={}", p.preset).into());
        if let Some(t) = &p.tune {
            args.push("-p".into());
            args.push(format!("tune={t}").into());
        }
        args.push("-o".into());
        args.push(out_heic.clone().into_os_string());
        args.push(src_png.clone().into_os_string());

        let run = HelperSpec::new(&exe, cancel)
            .args(args.iter())
            .timeout(self.ctx.helper_timeout)
            .run()?;
        check_cancel(cancel)?;

        let bytes = std::fs::read(&out_heic).map_err(|e| {
            DoError::new(
                ErrorCode::HelperFailed,
                "heif-enc reported success but wrote no file",
            )
            .with_detail(e.to_string())
        })?;

        // --- report what actually landed in the container -------------------------------
        self.report_metadata(&out_heic, md, &mut encoded, cancel)?;

        if p.lossless {
            self.verify_lossless(&out_heic, &staged, cancel)?;
            notes.push(
                "lossless was verified by decoding the finished file with heif-dec and \
                 comparing every sample against the input"
                    .to_string(),
            );
        }
        if staged.width % 2 == 1 || staged.height % 2 == 1 {
            notes.push(format!(
                "{}x{} has an odd side; HEVC codes even macroblocks, so libheif adds a clean \
                 aperture ('clap') property that crops the padding back on display",
                staged.width, staged.height
            ));
        }
        for line in run.stdout_text().lines().chain(run.stderr_text().lines()) {
            let l = line.trim();
            if l.to_ascii_lowercase().contains("warning") {
                notes.push(format!("heif-enc: {l}"));
            }
        }

        encoded.bytes = bytes;
        encoded.engines = vec![(
            EngineId::LibheifHelper,
            format!(
                "{} ({})",
                probe_version(&exe, &["--version"]).unwrap_or_else(|_| "unknown".into()),
                caps.title
            ),
        )];
        encoded.notes.extend(notes);
        Ok(encoded)
    }
}

impl HeifEncoder {
    /// Re-read the finished container and record which metadata kinds are genuinely in it.
    fn report_metadata(
        &self,
        file: &Path,
        md: &crate::api::MetadataBlobs,
        encoded: &mut Encoded,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<()> {
        let Some(info_exe) = self.ctx.helper(HEIF_INFO) else {
            // Without heif-info nothing can be asserted, so nothing is claimed.
            for k in md.kinds() {
                if matches!(
                    k,
                    MetadataKind::Icc | MetadataKind::Exif | MetadataKind::Xmp
                ) {
                    encoded.refused(
                        k,
                        "heif-info is not present, so it cannot be confirmed that libheif \
                         copied this block out of the intermediate PNG",
                    );
                }
            }
            return Ok(());
        };
        let out = HelperSpec::new(info_exe, cancel)
            .arg(file)
            .timeout(self.ctx.helper_timeout)
            .run()?;
        let parsed = crate::decode_heif::parse_heif_info(&out.stdout_text())?;
        let item = parsed.primary()?;
        let has_icc = matches!(item.color_profile.as_deref(), Some("prof") | Some("rICC"));
        let has = |name: &str| {
            item.metadata
                .iter()
                .any(|(n, _)| n.eq_ignore_ascii_case(name))
        };
        for (kind, supplied, present, why) in [
            (
                MetadataKind::Icc,
                md.icc.as_ref().is_some_and(|b| !b.is_empty()),
                has_icc,
                "libpng refused the ICC profile in the intermediate PNG (it must be a \
                 structurally valid ICC file), so libheif never saw it",
            ),
            (
                MetadataKind::Exif,
                md.exif.as_ref().is_some_and(|b| !b.is_empty()),
                has("Exif"),
                "libheif did not copy the Exif block out of the intermediate PNG",
            ),
            (
                MetadataKind::Xmp,
                md.xmp.as_ref().is_some_and(|b| !b.is_empty()),
                has("XMP") || has("mime"),
                "libheif did not copy the XMP packet out of the intermediate PNG",
            ),
        ] {
            if supplied {
                if present {
                    encoded.wrote(kind);
                } else {
                    encoded.refused(kind, why);
                }
            }
        }
        Ok(())
    }

    fn verify_lossless(
        &self,
        heic: &Path,
        source: &Raster,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<()> {
        let dec = self.ctx.require_helper(helpers::HEIF_DEC)?;
        let dir = self.ctx.temp_dir()?;
        let png = dir.path().join("verify.png");
        HelperSpec::new(dec, cancel)
            .arg("-o")
            .arg(&png)
            .arg(heic)
            .timeout(self.ctx.helper_timeout)
            .run()?;
        let bytes = std::fs::read(&png).map_err(|e| {
            DoError::new(
                ErrorCode::VerificationFailed,
                "the lossless HEIC could not be decoded again for verification",
            )
            .with_detail(e.to_string())
        })?;
        let (h, frames) = png_io::decode_frames(&bytes, &self.ctx.limits, cancel)?;
        let back = png_io::frame_to_raster(
            &h,
            frames.first().ok_or_else(|| {
                DoError::new(
                    ErrorCode::VerificationFailed,
                    "verification decode produced no frame",
                )
            })?,
        )?;
        let (mismatches, max_abs) = back.compare_exact(source)?;
        if mismatches != 0 {
            return Err(DoError::new(
                ErrorCode::VerificationFailed,
                "lossless HEIC was requested but the round trip is not sample-exact",
            )
            .with_detail(format!(
                "{mismatches} samples differ, largest difference {max_abs}"
            )));
        }
        Ok(())
    }
}

/// Build a [`Raster`] the encoder accepts from 8-bit interleaved samples (helper for
/// callers that already have bytes).
pub fn raster_from_u8(width: u32, height: u32, channels: u8, samples: Vec<u8>) -> DoResult<Raster> {
    pixels::raster_u8(
        width,
        height,
        channels,
        samples,
        do_raster::ColorInfo::default(),
    )
}

/// Sample precision an encode at `bit_depth` will claim.
pub fn precision_for(bit_depth: u8) -> SamplePrecision {
    pixels::precision_for_bits(bit_depth)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Decoder, FrameSelection, MetadataBlobs};
    use crate::decode_heif::HeifDecoder;
    use do_raster::ColorInfo;
    use do_types::capability::ResourceLimits;
    use do_types::inspect::{AlphaMode, ChromaSubsampling, ImageInfo};

    const SAMPLE_PARAMS: &str = "\
Parameters for encoder `x265 HEVC encoder (4.1)`:
  quality, default=50, [0;100]
  lossless, default=false
  preset, default=slow, { ultrafast,superfast,veryfast,faster,fast,medium,slow,slower,veryslow,placebo }
  tune, default=ssim, { psnr,ssim,grain,fastdecode }
  tu-intra-depth, default=2, [1;4]
  complexity, [0;100]
  chroma, default=420, { 420,422,444 }
";

    const SAMPLE_LIST: &str = "\
AVC encoders:
AVIF encoders:
HEIC encoders:
- x265 = x265 HEVC encoder (4.1) [default]
JPEG encoders:
- jpeg = libjpeg-turbo 3.2.0 (libjpeg 6.2) [default]
";

    fn caps() -> EncoderCapabilities {
        parse_encoder_params(SAMPLE_PARAMS).unwrap()
    }

    fn ctx() -> CodecContext {
        CodecContext::discover_or_empty()
    }

    fn have_tools() -> bool {
        let c = ctx();
        c.helper(helpers::HEIF_ENC).is_some()
            && c.helper(helpers::HEIF_DEC).is_some()
            && c.helper(HEIF_INFO).is_some()
    }

    fn rgb8(w: u32, h: u32) -> Raster {
        let mut v = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                v.push((x * 5 % 256) as u8);
                v.push((y * 3 % 256) as u8);
                v.push(((x * y) % 256) as u8);
            }
        }
        pixels::raster_u8(w, h, 3, v, ColorInfo::default()).unwrap()
    }

    fn rgb16(w: u32, h: u32) -> Raster {
        let v: Vec<u16> = (0..(w * h * 3))
            .map(|i| ((i * 7919) % 65536) as u16)
            .collect();
        pixels::raster_u16(w, h, 3, v, SamplePrecision::Int16, ColorInfo::default()).unwrap()
    }

    #[test]
    fn the_encoder_parameter_list_is_parsed_exactly() {
        let c = caps();
        assert_eq!(c.title, "x265 HEVC encoder (4.1)");
        assert_eq!(c.params.len(), 7);
        assert_eq!(
            c.get("quality").unwrap().kind,
            ParamKind::Int { min: 0, max: 100 }
        );
        assert_eq!(c.get("lossless").unwrap().kind, ParamKind::Bool);
        assert_eq!(
            c.get("chroma").unwrap().kind,
            ParamKind::Enum(vec!["420".into(), "422".into(), "444".into()])
        );
        assert_eq!(c.get("preset").unwrap().default.as_deref(), Some("slow"));
        assert_eq!(
            c.get("tune").unwrap().kind,
            ParamKind::Enum(vec![
                "psnr".into(),
                "ssim".into(),
                "grain".into(),
                "fastdecode".into()
            ])
        );
        assert_eq!(
            c.get("complexity").unwrap().kind,
            ParamKind::Int { min: 0, max: 100 }
        );
        assert!(c.check("preset", "medium").is_ok());
        assert_eq!(
            c.check("preset", "turbo").unwrap_err().code,
            ErrorCode::ParameterOutOfRange
        );
        assert_eq!(
            c.check("quality", "101").unwrap_err().code,
            ErrorCode::ParameterOutOfRange
        );
        assert_eq!(
            c.require("nonexistent").unwrap_err().code,
            ErrorCode::UnsupportedByEngine
        );
    }

    #[test]
    fn the_encoder_list_is_parsed_and_names_the_default_heic_plugin() {
        let l = parse_list_encoders(SAMPLE_LIST);
        let heic: Vec<&ListedEncoder> = l.iter().filter(|e| e.family == "HEIC").collect();
        assert_eq!(heic.len(), 1);
        assert_eq!(heic[0].id, "x265");
        assert!(heic[0].is_default);
        assert!(
            !l.iter().any(|e| e.family == "AVIF"),
            "this build lists no AVIF encoder"
        );
    }

    #[test]
    fn av1_is_rejected_with_a_pointer_at_the_avif_adapter() {
        let p = HeifParams {
            codec: HeifCodec::Av1,
            ..Default::default()
        };
        let e = validate(&p, &caps(), 3, 8).unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
        assert!(e.suggestion.unwrap().contains("AVIF"));
    }

    #[test]
    fn unsupported_values_are_refused_with_the_named_constraint() {
        let c = caps();
        let base = HeifParams::default();
        assert!(validate(&base, &c, 3, 8).is_ok());

        let mut p = base.clone();
        p.chroma = AvifChroma::Yuv400;
        let e = validate(&p, &c, 1, 8).unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedByEngine);
        assert!(e.detail.unwrap().contains("420, 422, 444"));

        let mut p = base.clone();
        p.preset = "insane".into();
        assert_eq!(
            validate(&p, &c, 3, 8).unwrap_err().code,
            ErrorCode::ParameterOutOfRange
        );

        let mut p = base.clone();
        p.tune = Some("butteraugli".into());
        assert_eq!(
            validate(&p, &c, 3, 8).unwrap_err().code,
            ErrorCode::ParameterOutOfRange
        );

        let mut p = base.clone();
        p.quality = 200;
        assert_eq!(
            validate(&p, &c, 3, 8).unwrap_err().code,
            ErrorCode::ParameterOutOfRange
        );

        let mut p = base.clone();
        p.bit_depth = 14;
        assert_eq!(
            validate(&p, &c, 3, 8).unwrap_err().code,
            ErrorCode::ParameterOutOfRange
        );
    }

    #[test]
    fn lossless_refuses_what_cannot_be_exact_and_quality_100_is_not_lossless() {
        let c = caps();
        let ok = HeifParams {
            lossless: true,
            chroma: AvifChroma::Yuv444,
            bit_depth: 8,
            ..Default::default()
        };
        assert!(validate(&ok, &c, 3, 8).is_ok());

        let mut p = ok.clone();
        p.chroma = AvifChroma::Yuv420;
        assert_eq!(
            validate(&p, &c, 3, 8).unwrap_err().code,
            ErrorCode::LosslessContractViolation
        );

        let mut p = ok.clone();
        p.bit_depth = 10;
        assert_eq!(
            validate(&p, &c, 3, 8).unwrap_err().code,
            ErrorCode::LosslessContractViolation
        );

        assert_eq!(
            validate(&ok, &c, 3, 16).unwrap_err().code,
            ErrorCode::LosslessContractViolation
        );

        let q100 = HeifParams {
            quality: 100,
            lossless: false,
            ..Default::default()
        };
        assert!(validate(&q100, &c, 3, 8).is_ok());
        assert!(!q100.lossless);
    }

    #[test]
    fn missing_helper_is_unsupported_by_engine_naming_the_path() {
        let e = HeifEncoder::new(CodecContext::new("Z:/no/such/dir"));
        let pr = e.probe();
        assert!(!pr.available);
        assert!(pr.unavailable_reason.unwrap().contains("heif-enc"));

        let seq = pixels::single(rgb8(8, 8));
        let md = MetadataBlobs::default();
        let err = e
            .encode(
                &EncodeInput::new(&seq, &md),
                &EncodeParams::Heif(HeifParams::default()),
                &|| false,
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::UnsupportedByEngine);
        assert!(err.detail.unwrap().contains("heif-enc"));
    }

    #[test]
    fn wrong_params_and_multiple_frames_are_refused() {
        let e = HeifEncoder::discover();
        let seq = pixels::single(rgb8(4, 4));
        let md = MetadataBlobs::default();
        assert_eq!(
            e.encode(
                &EncodeInput::new(&seq, &md),
                &EncodeParams::Png(Default::default()),
                &|| false
            )
            .unwrap_err()
            .code,
            ErrorCode::Internal
        );

        let multi = do_raster::RasterSequence {
            canvas_width: 4,
            canvas_height: 4,
            frames: vec![rgb8(4, 4), rgb8(4, 4)],
            is_animation: false,
            loop_count: 0,
        };
        assert_eq!(
            e.encode(
                &EncodeInput::new(&multi, &md),
                &EncodeParams::Heif(HeifParams::default()),
                &|| false
            )
            .unwrap_err()
            .code,
            ErrorCode::IncompatibleParameters
        );
    }

    #[test]
    fn the_installed_plugin_reports_the_parameters_this_module_documents() {
        if !have_tools() {
            eprintln!("skipped: libheif helpers not present");
            return;
        }
        let e = HeifEncoder::discover();
        let c = e.encoder_capabilities().unwrap();
        assert!(c.title.contains("x265"), "{}", c.title);
        for name in ["quality", "lossless", "preset", "tune", "chroma"] {
            assert!(c.get(name).is_some(), "plugin lost the '{name}' parameter");
        }
        assert_eq!(e.heic_encoder_id().unwrap(), "x265");
    }

    #[test]
    fn encode_then_decode_reports_the_real_bit_depth_and_chroma() {
        if !have_tools() {
            eprintln!("skipped: libheif helpers not present");
            return;
        }
        let e = HeifEncoder::discover();
        let d = HeifDecoder::discover();
        let c = ctx();
        let dir = c.temp_dir().unwrap();
        let md = MetadataBlobs::default();

        // 8-bit, 4:4:4.
        let seq = pixels::single(rgb8(96, 64));
        let out = e
            .encode(
                &EncodeInput::new(&seq, &md),
                &EncodeParams::Heif(HeifParams {
                    quality: 85,
                    chroma: AvifChroma::Yuv444,
                    preset: "ultrafast".into(),
                    tune: Some("psnr".into()),
                    ..Default::default()
                }),
                &|| false,
            )
            .unwrap();
        assert_eq!(crate::sniff::sniff(&out.bytes), Some(Format::Heif));
        let f = dir.path().join("a.heic");
        std::fs::write(&f, &out.bytes).unwrap();
        let i = d.inspect(&f, &ResourceLimits::default()).unwrap();
        assert_eq!(i.precision, SamplePrecision::Int8);
        assert_eq!(i.chroma, Some(ChromaSubsampling::Yuv444));
        assert!(i.variant.contains("HEVC"), "{}", i.variant);
        assert_eq!((i.width, i.height), (96, 64));

        // 10-bit from a 16-bit source, 4:2:0.
        let seq = pixels::single(rgb16(96, 64));
        let out = e
            .encode(
                &EncodeInput::new(&seq, &md),
                &EncodeParams::Heif(HeifParams {
                    quality: 90,
                    bit_depth: 10,
                    chroma: AvifChroma::Yuv420,
                    preset: "ultrafast".into(),
                    ..Default::default()
                }),
                &|| false,
            )
            .unwrap();
        let f = dir.path().join("b.heic");
        std::fs::write(&f, &out.bytes).unwrap();
        let i = d.inspect(&f, &ResourceLimits::default()).unwrap();
        assert_eq!(i.precision, SamplePrecision::Int10, "{}", i.variant);
        assert_eq!(i.chroma, Some(ChromaSubsampling::Yuv420));
    }

    #[test]
    fn lossless_heic_round_trip_is_sample_exact() {
        if !have_tools() {
            eprintln!("skipped: libheif helpers not present");
            return;
        }
        let src = rgb8(64, 64);
        let seq = pixels::single(src.clone());
        let md = MetadataBlobs::default();
        let out = HeifEncoder::discover()
            .encode(
                &EncodeInput::new(&seq, &md),
                &EncodeParams::Heif(HeifParams {
                    lossless: true,
                    chroma: AvifChroma::Yuv444,
                    preset: "ultrafast".into(),
                    ..Default::default()
                }),
                &|| false,
            )
            .unwrap();
        assert!(out.notes.iter().any(|n| n.contains("verified")));

        let c = ctx();
        let dir = c.temp_dir().unwrap();
        let f = dir.path().join("ll.heic");
        std::fs::write(&f, &out.bytes).unwrap();
        let back = HeifDecoder::discover()
            .decode(&f, FrameSelection::All, &ResourceLimits::default(), &|| {
                false
            })
            .unwrap()
            .into_single()
            .unwrap();
        assert_eq!(back.compare_exact(&src).unwrap(), (0, 0.0));
    }

    /// An RGBA raster with a real alpha gradient and non-neutral RGB hidden under the
    /// fully transparent column, so a writer that discards or premultiplies alpha shows up.
    fn rgba8(w: u32, h: u32) -> Raster {
        let mut v = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                v.push((x * 5 % 256) as u8);
                v.push((y * 3 % 256) as u8);
                v.push(((x + y) * 2 % 256) as u8);
                // Column 0 is fully transparent, the rest ramps up to opaque.
                v.push(if x == 0 {
                    0
                } else {
                    (255u32 * x / (w - 1).max(1)) as u8
                });
            }
        }
        pixels::raster_u8(w, h, 4, v, ColorInfo::default()).unwrap()
    }

    /// Write `bytes` to a scratch file and decode it back through the `heif-dec` adapter.
    fn round_trip(bytes: &[u8], name: &str) -> (Raster, ImageInfo) {
        let c = ctx();
        let dir = c.temp_dir().unwrap();
        let f = dir.path().join(name);
        std::fs::write(&f, bytes).unwrap();
        let d = HeifDecoder::discover();
        let info = d.inspect(&f, &ResourceLimits::default()).unwrap();
        let raster = d
            .decode(&f, FrameSelection::All, &ResourceLimits::default(), &|| {
                false
            })
            .unwrap()
            .into_single()
            .unwrap();
        (raster, info)
    }

    #[test]
    fn eight_bit_420_encodes_and_reopens_with_the_stored_geometry_and_chroma() {
        if !have_tools() {
            eprintln!("skipped: libheif helpers not present");
            return;
        }
        // The plain, default case: 8-bit, 4:2:0, lossy. It must reopen through `heif-dec`
        // at the right size and be reported as what it is, not as a lossless copy.
        let src = rgb8(96, 64);
        let seq = pixels::single(src.clone());
        let md = MetadataBlobs::default();
        let out = HeifEncoder::discover()
            .encode(
                &EncodeInput::new(&seq, &md),
                &EncodeParams::Heif(HeifParams {
                    quality: 80,
                    chroma: AvifChroma::Yuv420,
                    bit_depth: 8,
                    preset: "ultrafast".into(),
                    ..Default::default()
                }),
                &|| false,
            )
            .unwrap();
        assert!(!out.bytes.is_empty());
        assert!(
            !out.notes.iter().any(|n| n.contains("verified")),
            "a lossy encode must not claim verification: {:?}",
            out.notes
        );

        let (back, info) = round_trip(&out.bytes, "q80-420.heic");
        assert_eq!((back.width, back.height), (src.width, src.height));
        assert_eq!(info.precision, SamplePrecision::Int8);
        assert_eq!(
            info.chroma,
            Some(ChromaSubsampling::Yuv420),
            "the stored chroma must be reported: {}",
            info.variant
        );
        // Lossy, so not exact — but the picture must still be the picture.
        let (mismatches, _) = back.compare_exact(&src).unwrap();
        assert!(mismatches > 0, "a lossy HEVC encode came back bit-exact?");
        let a = match &back.samples {
            Samples::U8(v) => v.clone(),
            other => panic!("expected 8-bit samples, got {:?}", other.format()),
        };
        let b = match &src.samples {
            Samples::U8(v) => v.clone(),
            _ => unreachable!(),
        };
        let mean = a
            .iter()
            .zip(&b)
            .map(|(x, y)| (*x as i32 - *y as i32).unsigned_abs() as f64)
            .sum::<f64>()
            / b.len() as f64;
        eprintln!("heif-enc q80 4:2:0 mean |error| = {mean:.3}");
        assert!(
            mean < 20.0,
            "q80 4:2:0 is {mean:.2} levels from the source on average, which is not an \
             encode of this image"
        );
    }

    #[test]
    fn alpha_survives_the_helper_and_is_exact_when_lossless() {
        if !have_tools() {
            eprintln!("skipped: libheif helpers not present");
            return;
        }
        let src = rgba8(64, 48);
        assert!(src.has_alpha());
        let seq = pixels::single(src.clone());
        let md = MetadataBlobs::default();

        // Lossless 4:4:4 keeps the alpha channel *and* the RGB stored under alpha 0, which
        // is the only way to prove the helper did not premultiply or drop anything.
        let lossless = HeifEncoder::discover()
            .encode(
                &EncodeInput::new(&seq, &md),
                &EncodeParams::Heif(HeifParams {
                    lossless: true,
                    chroma: AvifChroma::Yuv444,
                    preset: "ultrafast".into(),
                    ..Default::default()
                }),
                &|| false,
            )
            .unwrap();
        let (back, info) = round_trip(&lossless.bytes, "alpha-lossless.heic");
        assert_eq!(info.alpha, AlphaMode::Straight, "{}", info.variant);
        assert_eq!(back.channels, 4, "the alpha channel was dropped");
        assert_eq!(
            back.compare_exact(&src).unwrap(),
            (0, 0.0),
            "lossless HEIC with alpha is not sample-exact"
        );

        // And a lossy encode must still carry an alpha channel, even though the samples
        // change: silently flattening onto a background would be the worst outcome.
        let lossy = HeifEncoder::discover()
            .encode(
                &EncodeInput::new(&seq, &md),
                &EncodeParams::Heif(HeifParams {
                    quality: 85,
                    chroma: AvifChroma::Yuv420,
                    preset: "ultrafast".into(),
                    ..Default::default()
                }),
                &|| false,
            )
            .unwrap();
        let (back, info) = round_trip(&lossy.bytes, "alpha-lossy.heic");
        assert_eq!(back.channels, 4, "a lossy HEIC lost its alpha channel");
        assert_ne!(info.alpha, AlphaMode::None);
    }

    #[test]
    fn metadata_is_only_claimed_when_it_really_landed_in_the_container() {
        if !have_tools() {
            eprintln!("skipped: libheif helpers not present");
            return;
        }
        let exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x01\0\0\0\0\0\0\0".to_vec();
        let xmp = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"/>"#.to_vec();
        // A deliberately invalid ICC profile: libpng drops it, so it must be reported as
        // *not* embedded rather than assumed written.
        let bad_icc = b"this is not an ICC profile".to_vec();
        let md = MetadataBlobs {
            icc: Some(bad_icc),
            exif: Some(exif.clone()),
            xmp: Some(xmp.clone()),
            iptc: Some(b"iptc".to_vec()),
            native_text: vec![("Author".into(), "tests".into())],
        };
        let seq = pixels::single(rgb8(32, 32));
        let out = HeifEncoder::discover()
            .encode(
                &EncodeInput::new(&seq, &md),
                &EncodeParams::Heif(HeifParams {
                    preset: "ultrafast".into(),
                    ..Default::default()
                }),
                &|| false,
            )
            .unwrap();
        assert!(out.embedded.contains(&MetadataKind::Exif), "{out:?}");
        assert!(out.embedded.contains(&MetadataKind::Xmp), "{out:?}");
        assert!(
            out.not_embedded
                .iter()
                .any(|(k, _)| *k == MetadataKind::Icc),
            "an ICC profile libpng refused must not be claimed as embedded: {out:?}"
        );
        assert!(out
            .not_embedded
            .iter()
            .any(|(k, _)| *k == MetadataKind::Iptc));
        assert!(out
            .not_embedded
            .iter()
            .any(|(k, _)| *k == MetadataKind::NativeText));

        let c = ctx();
        let dir = c.temp_dir().unwrap();
        let f = dir.path().join("md.heic");
        std::fs::write(&f, &out.bytes).unwrap();
        let back = HeifDecoder::discover()
            .decode(&f, FrameSelection::All, &ResourceLimits::default(), &|| {
                false
            })
            .unwrap();
        assert_eq!(back.metadata.exif.as_deref(), Some(exif.as_slice()));
    }

    #[test]
    fn a_valid_icc_profile_does_reach_the_container() {
        if !have_tools() {
            eprintln!("skipped: libheif helpers not present");
            return;
        }
        let md = MetadataBlobs {
            icc: Some(minimal_srgb_like_icc()),
            ..Default::default()
        };
        let seq = pixels::single(rgb8(32, 32));
        let out = HeifEncoder::discover()
            .encode(
                &EncodeInput::new(&seq, &md),
                &EncodeParams::Heif(HeifParams {
                    preset: "ultrafast".into(),
                    ..Default::default()
                }),
                &|| false,
            )
            .unwrap();
        assert!(
            out.embedded.contains(&MetadataKind::Icc),
            "not embedded: {:?}",
            out.not_embedded
        );
    }

    /// A structurally valid v4 RGB matrix/TRC profile, built here so the test does not
    /// depend on any system profile. It is not a colour-accurate sRGB definition and is
    /// never presented as one — it exists to exercise the embedding path.
    fn minimal_srgb_like_icc() -> Vec<u8> {
        fn xyz(x: f64, y: f64, z: f64) -> Vec<u8> {
            let mut v = b"XYZ \0\0\0\0".to_vec();
            for c in [x, y, z] {
                v.extend_from_slice(&((c * 65536.0) as i32).to_be_bytes());
            }
            v
        }
        fn curv() -> Vec<u8> {
            let mut v = b"curv\0\0\0\0".to_vec();
            v.extend_from_slice(&0u32.to_be_bytes());
            v
        }
        let tags: Vec<(&[u8; 4], Vec<u8>)> = vec![
            (b"wtpt", xyz(0.9642, 1.0, 0.8249)),
            (b"rXYZ", xyz(0.4360, 0.2225, 0.0139)),
            (b"gXYZ", xyz(0.3851, 0.7169, 0.0971)),
            (b"bXYZ", xyz(0.1431, 0.0606, 0.7141)),
            (b"rTRC", curv()),
            (b"gTRC", curv()),
            (b"bTRC", curv()),
        ];
        let mut header = vec![0u8; 128];
        header[8..12].copy_from_slice(&0x0430_0000u32.to_be_bytes());
        header[12..16].copy_from_slice(b"mntr");
        header[16..20].copy_from_slice(b"RGB ");
        header[20..24].copy_from_slice(b"XYZ ");
        header[36..40].copy_from_slice(b"acsp");
        header[68..72].copy_from_slice(&63190i32.to_be_bytes());
        header[72..76].copy_from_slice(&65536i32.to_be_bytes());
        header[76..80].copy_from_slice(&54061i32.to_be_bytes());

        let mut table = (tags.len() as u32).to_be_bytes().to_vec();
        let mut body = Vec::new();
        let base = 128 + 4 + 12 * tags.len();
        for (sig, data) in &tags {
            table.extend_from_slice(*sig);
            table.extend_from_slice(&((base + body.len()) as u32).to_be_bytes());
            table.extend_from_slice(&(data.len() as u32).to_be_bytes());
            body.extend_from_slice(data);
            while body.len() % 4 != 0 {
                body.push(0);
            }
        }
        let mut out = header;
        out.extend_from_slice(&table);
        out.extend_from_slice(&body);
        let len = out.len() as u32;
        out[0..4].copy_from_slice(&len.to_be_bytes());
        out
    }

    #[test]
    fn cancellation_is_honoured() {
        if !have_tools() {
            eprintln!("skipped: libheif helpers not present");
            return;
        }
        let seq = pixels::single(rgb8(16, 16));
        let md = MetadataBlobs::default();
        let e = HeifEncoder::discover()
            .encode(
                &EncodeInput::new(&seq, &md),
                &EncodeParams::Heif(HeifParams::default()),
                &|| true,
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
    }
}
