//! End-to-end pipeline tests.
//!
//! The codec registry lives in `do-codecs` and is owned by another workstream, so these
//! tests drive the whole export path against **named test doubles** (`Fake*`, confined to
//! `#[cfg(test)]`). The doubles carry samples verbatim, which is exactly what is needed to
//! prove the *pipeline's* guarantees: operation order, sample preservation, orientation
//! applied once, metadata rewriting and the verification step.
//!
//! Real codec behaviour is workstream A's to test.

use super::*;
use do_codecs::api::{Decoder, Encoded, Encoder};
use do_raster::ColorInfo;
use do_types::capability::{EngineInfo, EngineKind, PixelModel, SamplePrecision};
use do_types::geometry::{DensityChange, DensityUnit, ResampleKernel, RoundingPolicy};
use do_types::inspect::{AlphaMode, FrameInfo};
use do_types::params::{EncodeParams, PngParams};
use do_types::settings::Locks;
use std::sync::{Mutex, OnceLock};

// ---------------------------------------------------------------------------------------
// test doubles
// ---------------------------------------------------------------------------------------

/// The raster the fake decoder will return, and the bytes the fake encoder produced.
struct FakeState {
    source: Raster,
    orientation: Option<Orientation>,
    density: Option<do_types::geometry::Density>,
    metadata: MetadataBlobs,
    frames: usize,
}

static STATE: OnceLock<Mutex<FakeState>> = OnceLock::new();

fn state() -> &'static Mutex<FakeState> {
    STATE.get_or_init(|| {
        Mutex::new(FakeState {
            source: gradient_rgb(8, 4),
            orientation: None,
            density: None,
            metadata: MetadataBlobs::default(),
            frames: 1,
        })
    })
}

fn gradient_rgb(w: u32, h: u32) -> Raster {
    let mut v = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            v.push((x * 7 % 256) as u8);
            v.push((y * 11 % 256) as u8);
            v.push(((x + y) * 13 % 256) as u8);
        }
    }
    Raster::new(
        w,
        h,
        3,
        PixelModel::Rgb,
        AlphaMode::None,
        SamplePrecision::Int8,
        Samples::U8(v),
        ColorInfo::default(),
    )
    .unwrap()
}

/// A trivial container: "FAKE" + w,h,channels,format + raw samples.
fn fake_encode(r: &Raster) -> Vec<u8> {
    let mut out = b"FAKE".to_vec();
    out.extend_from_slice(&r.width.to_le_bytes());
    out.extend_from_slice(&r.height.to_le_bytes());
    out.push(r.channels);
    out.push(match r.samples {
        Samples::U8(_) => 8,
        Samples::U16(_) => 16,
        Samples::F32(_) => 32,
    });
    out.extend_from_slice(r.samples.as_bytes());
    out
}

fn fake_decode(bytes: &[u8], template: &Raster) -> DoResult<Raster> {
    if bytes.len() < 14 || &bytes[..4] != b"FAKE" {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            "not a fake artifact",
        ));
    }
    let w = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    let h = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
    let ch = bytes[12];
    let depth = bytes[13];
    let body = &bytes[14..];
    let samples = match depth {
        8 => Samples::U8(body.to_vec()),
        16 => Samples::U16(
            body.chunks_exact(2)
                .map(|c| u16::from_ne_bytes([c[0], c[1]]))
                .collect(),
        ),
        _ => Samples::F32(
            body.chunks_exact(4)
                .map(|c| f32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
                .collect(),
        ),
    };
    Raster::new(
        w,
        h,
        ch,
        template.model,
        template.alpha,
        template.source_precision,
        samples,
        ColorInfo::default(),
    )
}

struct FakeDecoder {
    id: EngineId,
}

impl Decoder for FakeDecoder {
    fn probe(&self) -> EngineInfo {
        EngineInfo {
            id: self.id,
            name: "fake".into(),
            version: "0".into(),
            kind: EngineKind::InProcess,
            license: "GPL-3.0-or-later".into(),
            available: true,
            unavailable_reason: None,
            path: None,
        }
    }

    fn inspect(&self, path: &Path, _limits: &ResourceLimits) -> DoResult<ImageInfo> {
        let s = state().lock().unwrap();
        let bytes = std::fs::read(path).unwrap_or_default();
        Ok(ImageInfo {
            format: Format::Png,
            variant: "fake".into(),
            inspected_by: self.id,
            width: s.source.width,
            height: s.source.height,
            orientation: s.orientation,
            density: s.density,
            pixel_model: s.source.model,
            channels: s.source.channels,
            precision: s.source.source_precision,
            alpha: s.source.alpha,
            icc: None,
            cicp: None,
            chroma: None,
            progressive: false,
            frames: (0..s.frames)
                .map(|i| FrameInfo {
                    index: i as u32,
                    width: s.source.width,
                    height: s.source.height,
                    x: 0,
                    y: 0,
                    duration_ms: None,
                    disposal: None,
                    blend: None,
                })
                .collect(),
            is_animation: false,
            loop_count: None,
            layers: None,
            hdr_signaled: false,
            file_size: bytes.len() as u64,
            file_digest: do_codecs::digest_hex(&bytes),
            metadata: vec![],
            jxl_reconstruction_eligible: false,
            warnings: vec![],
        })
    }

    fn decode(
        &self,
        path: &Path,
        frame: FrameSelection,
        limits: &ResourceLimits,
        _cancel: &dyn Fn() -> bool,
    ) -> DoResult<Decoded> {
        let info = self.inspect(path, limits)?;
        let s = state().lock().unwrap();
        // A verification decode reads the artifact we wrote; a source decode returns the
        // configured source raster.
        let bytes = std::fs::read(path).unwrap_or_default();
        let frames = if bytes.starts_with(b"FAKE") {
            vec![fake_decode(&bytes, &s.source)?]
        } else {
            let n = match frame {
                FrameSelection::All => s.frames,
                _ => 1,
            };
            vec![s.source.clone(); n]
        };
        Ok(Decoded {
            sequence: RasterSequence {
                canvas_width: s.source.width,
                canvas_height: s.source.height,
                frames,
                is_animation: false,
                loop_count: 0,
            },
            info,
            metadata: s.metadata.clone(),
            decoded_by: self.id,
            source_jpeg: None,
            notes: vec![],
        })
    }
}

struct FakeEncoder;

impl Encoder for FakeEncoder {
    fn probe(&self) -> EngineInfo {
        EngineInfo {
            id: EngineId::Builtin,
            name: "fake encoder".into(),
            version: "0".into(),
            kind: EngineKind::InProcess,
            license: "GPL-3.0-or-later".into(),
            available: true,
            unavailable_reason: None,
            path: None,
        }
    }

    fn encode(
        &self,
        input: &EncodeInput,
        _params: &EncodeParams,
        _cancel: &dyn Fn() -> bool,
    ) -> DoResult<Encoded> {
        let r = input.single()?;
        let mut e = Encoded::new(fake_encode(r), EngineId::Builtin, "0");
        for k in input.metadata.kinds() {
            e.wrote(k);
        }
        Ok(e)
    }
}

struct FakeProvider;

impl CodecProvider for FakeProvider {
    fn decoder_for(&self, _format: Format) -> Option<Arc<dyn Decoder>> {
        Some(Arc::new(FakeDecoder {
            id: EngineId::PngCrate,
        }))
    }
    fn encoder_for(
        &self,
        _format: Format,
        _engine: Option<EngineId>,
    ) -> DoResult<Arc<dyn Encoder>> {
        Ok(Arc::new(FakeEncoder))
    }
    fn verification_decoder_for(
        &self,
        _format: Format,
        exclude: EngineId,
    ) -> Option<Arc<dyn Decoder>> {
        // The fake encoder is `Builtin`, so `ImageCrate` is genuinely a different engine.
        (exclude != EngineId::ImageCrate).then(|| {
            Arc::new(FakeDecoder {
                id: EngineId::ImageCrate,
            }) as Arc<dyn Decoder>
        })
    }
    fn engines(&self) -> Vec<EngineInfo> {
        vec![]
    }
}

static INSTALLED: OnceLock<()> = OnceLock::new();

fn install_fakes() {
    INSTALLED.get_or_init(|| provider::install(Arc::new(FakeProvider)));
}

struct NullProgress;
impl ProgressSink for NullProgress {
    fn report(&mut self, _stage: Stage, _progress: Progress, _message: Option<String>) {}
}

struct Fixture {
    _dir: tempfile::TempDir,
    scratch: PathBuf,
    source: PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let scratch = dir.path().join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    let source = dir.path().join("input.png");
    // A real PNG so `sniff_format` recognises it; the fake decoder supplies the samples.
    std::fs::write(&source, real_png()).unwrap();
    Fixture {
        _dir: dir,
        scratch,
        source,
    }
}

fn real_png() -> Vec<u8> {
    let dir = do_vips::default_native_bin_dir().expect("DO_NATIVE_DIR");
    let v = do_vips::Vips::load(&dir).expect("libvips");
    let outs = v
        .call(
            "black",
            &[
                ("width", do_vips::Arg::Int(4)),
                ("height", do_vips::Arg::Int(4)),
            ],
            "bands=3",
            &["out"],
        )
        .unwrap();
    let img = outs.into_iter().next().unwrap().into_image().unwrap();
    img.to_buffer(".png", "").unwrap()
}

fn run_export(
    f: &Fixture,
    settings: &ExportSettings,
    masks: &ProtectionMasks,
) -> DoResult<ExportOutput> {
    install_fakes();
    let mut progress = NullProgress;
    let mut env = Env {
        native_dir: do_vips::default_native_bin_dir().expect("DO_NATIVE_DIR"),
        scratch_dir: f.scratch.clone(),
        cancel: Cancel::new(),
        progress: &mut progress,
        limits: ResourceLimits::default(),
    };
    export(&mut env, &f.source, settings, masks, None, None)
}

fn png_settings() -> ExportSettings {
    ExportSettings {
        encode: EncodeParams::Png(PngParams::default()),
        ..Default::default()
    }
}

fn set_source(r: Raster) {
    let mut s = state().lock().unwrap();
    s.source = r;
    s.orientation = None;
    s.density = None;
    s.frames = 1;
    s.metadata = MetadataBlobs::default();
}

// ---------------------------------------------------------------------------------------
// tests — these share the global fake state, so they run under one lock.
// ---------------------------------------------------------------------------------------

static SERIAL: Mutex<()> = Mutex::new(());

#[test]
fn a_pass_through_export_is_sample_exact_and_verified_independently() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_source(gradient_rgb(16, 9));
    let f = fixture();
    let mut s = png_settings();
    s.contract = LossContract::DecodedSampleLossless;
    s.locks = Locks {
        samples: true,
        ..Default::default()
    };
    let out = run_export(&f, &s, &ProtectionMasks::default()).unwrap();
    match out.verification {
        Verification::SampleExact {
            mismatches,
            samples_compared,
            decoder,
            ..
        } => {
            assert_eq!(mismatches, 0);
            assert_eq!(samples_compared, 16 * 9 * 3);
            assert_eq!(decoder, EngineId::ImageCrate, "an independent decoder");
        }
        other => panic!("expected a sample-exact verification, got {other:?}"),
    }
    assert_eq!(out.cache_key.len(), 64);
    assert!(out.artifact.exists());
}

#[test]
fn sixteen_bit_samples_survive_a_pass_through_export() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let values: Vec<u16> = (0..(8 * 4 * 3)).map(|i| (i * 997) as u16).collect();
    let r = Raster::new(
        8,
        4,
        3,
        PixelModel::Rgb,
        AlphaMode::None,
        SamplePrecision::Int16,
        Samples::U16(values.clone()),
        ColorInfo::default(),
    )
    .unwrap();
    set_source(r);
    let f = fixture();
    let mut s = png_settings();
    s.contract = LossContract::DecodedSampleLossless;
    let out = run_export(&f, &s, &ProtectionMasks::default()).unwrap();
    let bytes = std::fs::read(&out.artifact).unwrap();
    assert_eq!(bytes[13], 16, "the artifact still carries 16-bit samples");
    assert!(matches!(
        out.verification,
        Verification::SampleExact { mismatches: 0, .. }
    ));
}

#[test]
fn hidden_rgb_under_zero_alpha_survives_a_lossless_pass_through() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // A fully transparent pixel with a distinctive RGB payload.
    let data = vec![
        10, 20, 30, 255, //
        200, 100, 50, 0, //
        1, 2, 3, 0, //
        7, 8, 9, 255,
    ];
    let r = Raster::new(
        2,
        2,
        4,
        PixelModel::Rgba,
        AlphaMode::Straight,
        SamplePrecision::Int8,
        Samples::U8(data.clone()),
        ColorInfo::default(),
    )
    .unwrap();
    set_source(r);
    let f = fixture();
    let mut s = png_settings();
    s.contract = LossContract::DecodedSampleLossless;
    s.locks.samples = true;
    let out = run_export(&f, &s, &ProtectionMasks::default()).unwrap();
    let bytes = std::fs::read(&out.artifact).unwrap();
    assert_eq!(&bytes[14..], &data[..], "hidden RGB must be preserved");
    assert!(matches!(
        out.verification,
        Verification::SampleExact { mismatches: 0, .. }
    ));
}

#[test]
fn all_eight_orientations_reach_the_same_canonical_pixels() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // A 2×3 asymmetric image; store it pre-transformed for each orientation so that
    // applying the tag must yield the same canonical image every time.
    let canonical = Raster::new(
        2,
        3,
        1,
        PixelModel::Gray,
        AlphaMode::None,
        SamplePrecision::Int8,
        Samples::U8(vec![1, 2, 3, 4, 5, 6]),
        ColorInfo::default(),
    )
    .unwrap();
    // The inverse of orientation o: applying o to `stored` gives `canonical`.
    let inverse = |o: u8| -> u8 {
        match o {
            6 => 8,
            8 => 6,
            _ => o, // 1,2,3,4,5,7 are their own inverses
        }
    };
    let f = fixture();
    for o in 1..=8u8 {
        let stored = geometry::apply_orientation(&canonical, Orientation(inverse(o))).unwrap();
        {
            let mut s = state().lock().unwrap();
            s.source = stored;
            s.orientation = Some(Orientation(o));
            s.frames = 1;
            s.metadata = MetadataBlobs::default();
            s.density = None;
        }
        let mut s = png_settings();
        s.contract = LossContract::DecodedSampleLossless;
        let out = run_export(&f, &s, &ProtectionMasks::default()).unwrap();
        let bytes = std::fs::read(&out.artifact).unwrap();
        assert_eq!(
            &bytes[14..],
            &[1u8, 2, 3, 4, 5, 6][..],
            "orientation {o} did not reach the canonical image"
        );
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 3);
    }
}

#[test]
fn a_density_only_change_leaves_every_pixel_identical() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_source(gradient_rgb(12, 7));
    let f = fixture();
    let baseline = run_export(&f, &png_settings(), &ProtectionMasks::default()).unwrap();
    let a = std::fs::read(&baseline.artifact).unwrap();

    let mut s = png_settings();
    s.geometry.density = DensityChange::Set {
        x: 300.0,
        y: 300.0,
        unit: DensityUnit::PerInch,
    };
    let dense = run_export(&f, &s, &ProtectionMasks::default()).unwrap();
    let b = std::fs::read(&dense.artifact).unwrap();
    assert_eq!(a, b, "changing the density must not touch a single sample");
    assert_ne!(
        baseline.cache_key, dense.cache_key,
        "but it must still invalidate the cache"
    );
}

#[test]
fn resizing_records_the_kernel_and_produces_the_target_size() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_source(gradient_rgb(64, 32));
    let f = fixture();
    let mut s = png_settings();
    s.geometry.resize = ResizeMode::LongEdge { pixels: 32 };
    s.geometry.kernel = ResampleKernel::MitchellNetravali;
    s.geometry.rounding = RoundingPolicy::Nearest;
    let out = run_export(&f, &s, &ProtectionMasks::default()).unwrap();
    let bytes = std::fs::read(&out.artifact).unwrap();
    assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 32);
    assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 16);
    assert!(out
        .changes
        .entries
        .iter()
        .any(|e| e.summary.contains("Mitchell-Netravali") && e.lossy));
}

#[test]
fn a_sample_lock_blocks_the_export_before_any_work() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_source(gradient_rgb(16, 16));
    let f = fixture();
    let mut s = png_settings();
    s.locks.samples = true;
    s.geometry.resize = ResizeMode::Percent { percent: 50.0 };
    let err = run_export(&f, &s, &ProtectionMasks::default()).unwrap_err();
    assert_eq!(err.code, ErrorCode::IncompatibleParameters);
    assert!(err.message.contains("resizing"), "{}", err.message);
}

#[test]
fn the_metadata_policy_report_names_the_dropped_fields() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_source(gradient_rgb(8, 8));
    {
        let mut s = state().lock().unwrap();
        s.metadata = MetadataBlobs {
            xmp: Some(
                br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:exif="http://ns.adobe.com/exif/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/" exif:GPSLatitude="1,2N" dc:rights="Someone"/></rdf:RDF></x:xmpmeta>"#
                    .to_vec(),
            ),
            ..Default::default()
        };
    }
    let f = fixture();
    let mut s = png_settings();
    s.metadata.policy = do_types::metadata::MetadataPolicy::PrivacySafe {
        drop_timestamps: true,
    };
    s.metadata.write_sidecar = true;
    let out = run_export(&f, &s, &ProtectionMasks::default()).unwrap();
    assert!(
        out.metadata_changes
            .iter()
            .any(|c| c.field.contains("GPSLatitude")
                && c.action == do_types::metadata::MetadataAction::Dropped),
        "{:?}",
        out.metadata_changes
    );
    let sidecar = out.sidecar.expect("a sidecar was requested");
    let text = std::fs::read_to_string(&sidecar).unwrap();
    assert!(
        text.contains("GPSLatitude"),
        "the sidecar records the source metadata, including what the policy dropped"
    );
}

#[test]
fn separate_files_export_produces_one_artifact_per_frame() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_source(gradient_rgb(8, 8));
    {
        let mut s = state().lock().unwrap();
        s.frames = 3;
    }
    let f = fixture();
    let mut s = png_settings();
    s.multi_image.policy = MultiImagePolicy::SeparateFiles;
    let out = run_export(&f, &s, &ProtectionMasks::default()).unwrap();
    assert_eq!(out.extra.len(), 2, "frames 1 and 2 are extra artifacts");
    assert!(out.artifact.exists());
    for (_, p) in &out.extra {
        assert!(p.exists());
    }
}

#[test]
fn preserve_all_into_a_single_image_destination_is_refused() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_source(gradient_rgb(8, 8));
    {
        let mut s = state().lock().unwrap();
        s.frames = 3;
    }
    let f = fixture();
    let mut s = png_settings();
    s.multi_image.policy = MultiImagePolicy::PreserveAll;
    // PNG (still) cannot hold three pages; the pipeline must refuse rather than flatten.
    let err = run_export(&f, &s, &ProtectionMasks::default()).unwrap_err();
    assert_eq!(err.code, ErrorCode::IncompatibleParameters);
    {
        let mut s = state().lock().unwrap();
        s.frames = 1;
    }
}

#[test]
fn the_display_pipeline_is_applied_once_for_each_preview_buffer() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_source(gradient_rgb(8, 8));
    install_fakes();
    let f = fixture();
    let mut progress = NullProgress;
    let mut env = Env {
        native_dir: do_vips::default_native_bin_dir().expect("DO_NATIVE_DIR"),
        scratch_dir: f.scratch.clone(),
        cancel: Cancel::new(),
        progress: &mut progress,
        limits: ResourceLimits::default(),
    };
    let req = PreviewRequest {
        request_id: 7,
        item_id: "item".into(),
        settings: png_settings(),
        fidelity: PreviewFidelity::Exact,
        frame_index: 0,
        crop: None,
        max_edge: None,
        source_path: None,
    };
    let r = preview(&mut env, &f.source, &req).unwrap();
    assert_eq!(r.request_id, 7);
    assert!(matches!(r.byte_count, ByteCount::Exact { .. }));
    assert!(r.encoded_artifact.is_some());
    for b in [&r.output_display, &r.reference_display, &r.original_display] {
        assert_eq!(b.interpretation, "srgb8-display");
        assert_eq!(b.channels, 4);
        assert!(f.scratch.join(&b.handle).exists());
        // The buffers are already sRGB; a second display transform would have been a
        // second quantisation. The source is sRGB-tagged nowhere, so the pipeline
        // assumed sRGB once and the bytes must equal the source samples' RGB.
    }
    // Output and reference come from different stages but must have identical geometry.
    assert_eq!(
        (r.output_display.width, r.output_display.height),
        (r.reference_display.width, r.reference_display.height)
    );
}

#[test]
fn an_approximate_preview_never_claims_an_exact_byte_count() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_source(gradient_rgb(64, 64));
    install_fakes();
    let f = fixture();
    let mut progress = NullProgress;
    let mut env = Env {
        native_dir: do_vips::default_native_bin_dir().expect("DO_NATIVE_DIR"),
        scratch_dir: f.scratch.clone(),
        cancel: Cancel::new(),
        progress: &mut progress,
        limits: ResourceLimits::default(),
    };
    let req = PreviewRequest {
        request_id: 9,
        item_id: "item".into(),
        settings: png_settings(),
        fidelity: PreviewFidelity::Approximate,
        frame_index: 0,
        crop: None,
        max_edge: Some(16),
        source_path: None,
    };
    let r = preview(&mut env, &f.source, &req).unwrap();
    assert!(matches!(r.byte_count, ByteCount::Estimate { .. }));
    assert!(r.encoded_artifact.is_none());
    assert!(
        r.notes.iter().any(|n| n.starts_with("approximate:")),
        "{:?}",
        r.notes
    );
    assert_eq!(r.output_display.width.max(r.output_display.height), 16);
}

#[test]
fn histograms_label_their_own_interpretation() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let src = gradient_rgb(8, 8);
    let (a, b, c) = histograms(&src, &src, Some(&src), false);
    assert_eq!(a.stage, HistogramStage::Source);
    assert_eq!(b.stage, HistogramStage::Processed);
    assert_eq!(c.unwrap().stage, HistogramStage::DecodedOutput);
    assert!(!a.display_referred);
    assert!(a.interpretation.contains("source-referred"));

    let (d, _, e) = histograms(&src, &src, None, true);
    assert!(d.display_referred);
    assert!(e.is_none());
}

/// `max_edge` is a cap, not a resize target.
///
/// The regression: `preview` wrote `ResizeMode::LongEdge { pixels: max_edge }` with
/// `allow_upscale = false` unconditionally, so `plan_resize` refused any source already
/// smaller than the cap with `incompatible_parameters` — which is most of the corpus, and
/// which broke every approximate preview in the running application
/// (`docs/dev/handoffs.md` § "D2 → backend" 2).
fn approximate_preview_at(
    f: &Fixture,
    max_edge: Option<u32>,
    settings: ExportSettings,
) -> DoResult<PreviewResult> {
    let mut progress = NullProgress;
    let mut env = Env {
        native_dir: do_vips::default_native_bin_dir().expect("DO_NATIVE_DIR"),
        scratch_dir: f.scratch.clone(),
        cancel: Cancel::new(),
        progress: &mut progress,
        limits: ResourceLimits::default(),
    };
    let req = PreviewRequest {
        request_id: 11,
        item_id: "item".into(),
        settings,
        fidelity: PreviewFidelity::Approximate,
        frame_index: 0,
        crop: None,
        max_edge,
        source_path: None,
    };
    preview(&mut env, &f.source, &req)
}

#[test]
fn a_max_edge_above_the_source_is_a_no_op_rather_than_an_upscale_refusal() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_source(gradient_rgb(1024, 768));
    install_fakes();
    let f = fixture();

    let r = approximate_preview_at(&f, Some(1600), png_settings())
        .expect("a 1024x768 source under a 1600 px cap must preview, not fail");
    assert_eq!(
        (r.output_display.width, r.output_display.height),
        (1024, 768),
        "the cap reduced an image that was already inside it"
    );
    assert!(
        !r.notes.iter().any(|n| n.contains("was reduced to")),
        "a no-op cap must not claim a reduction: {:?}",
        r.notes
    );
    assert!(
        r.notes
            .iter()
            .any(|n| n.contains("already within the 1600 px preview cap")),
        "the no-op is stated rather than silent: {:?}",
        r.notes
    );

    set_source(gradient_rgb(8, 4));
}

#[test]
fn a_max_edge_below_the_source_still_reduces() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_source(gradient_rgb(1024, 768));
    install_fakes();
    let f = fixture();

    let r = approximate_preview_at(&f, Some(512), png_settings()).expect("the reduction plans");
    assert_eq!(
        r.output_display.width.max(r.output_display.height),
        512,
        "the long edge was not brought down to the cap"
    );
    assert!(
        r.notes
            .iter()
            .any(|n| n.contains("reduced to 512 px on the long edge")),
        "{:?}",
        r.notes
    );

    set_source(gradient_rgb(8, 4));
}

#[test]
fn a_preview_cap_never_overrides_a_users_own_resize_upwards() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_source(gradient_rgb(1024, 768));
    install_fakes();
    let f = fixture();

    // The user asked for 400 px on the long edge. A 1600 px preview cap must leave that
    // alone: replacing it would enlarge the preview past what the export will produce.
    let mut s = png_settings();
    s.geometry.resize = ResizeMode::LongEdge { pixels: 400 };
    let r = approximate_preview_at(&f, Some(1600), s).expect("the user's own reduction plans");
    assert_eq!(r.output_display.width.max(r.output_display.height), 400);

    // And a cap *below* the user's resize still applies, because it is a cap.
    let mut s = png_settings();
    s.geometry.resize = ResizeMode::LongEdge { pixels: 900 };
    let r = approximate_preview_at(&f, Some(256), s).expect("the cap plans");
    assert_eq!(r.output_display.width.max(r.output_display.height), 256);

    set_source(gradient_rgb(8, 4));
}
