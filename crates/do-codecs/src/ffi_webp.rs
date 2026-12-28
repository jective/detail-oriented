//! libwebp FFI (`libwebp-sys` 0.14.4, statically linked).
//!
//! All `unsafe` for WebP lives here. Invariants held by every block below:
//!
//! * Structs handed to libwebp are initialised through the library's own
//!   `*InitInternal` entry points with the **matching** ABI version constant
//!   (`WEBP_ENCODER_ABI_VERSION` for config/picture, `WEBP_DEMUX_ABI_VERSION` for the
//!   demuxer and animation decoder, `WEBP_MUX_ABI_VERSION` for the muxer *and the
//!   animation encoder*), never with `mem::zeroed`.
//! * Every owning handle is released on every path, including error paths, by the RAII
//!   wrappers in this module.
//! * Input slices outlive the call that reads them; libwebp copies what it keeps.
//! * `WebPData.bytes` pointers returned by libwebp are copied into `Vec<u8>` before the
//!   producing handle is dropped.
//! * `WebPMuxError::WEBP_MUX_OK` is **1**, not 0, so results are compared to the named
//!   variant rather than tested for truthiness.

use crate::api::MetadataBlobs;
use do_types::error::{DoError, DoResult, ErrorCode};
use libwebp_sys as w;
use std::ffi::c_int;

/// Hard limit imposed by the WebP bitstream (14-bit dimensions).
pub const WEBP_MAX_DIMENSION: u32 = w::WEBP_MAX_DIMENSION;

/// Encoder library version as "major.minor.patch".
pub fn encoder_version() -> String {
    // SAFETY: a pure query with no arguments and no shared state.
    let v = unsafe { w::WebPGetEncoderVersion() };
    version_string(v)
}

/// Decoder library version.
pub fn decoder_version() -> String {
    // SAFETY: pure query.
    let v = unsafe { w::WebPGetDecoderVersion() };
    version_string(v)
}

/// Mux library version.
pub fn mux_version() -> String {
    // SAFETY: pure query.
    let v = unsafe { w::WebPGetMuxVersion() };
    version_string(v)
}

/// Demux library version.
pub fn demux_version() -> String {
    // SAFETY: pure query.
    let v = unsafe { w::WebPGetDemuxVersion() };
    version_string(v)
}

fn version_string(v: c_int) -> String {
    let v = v as u32;
    format!("{}.{}.{}", (v >> 16) & 0xFF, (v >> 8) & 0xFF, v & 0xFF)
}

fn err(msg: impl Into<String>) -> DoError {
    DoError::new(ErrorCode::MalformedInput, msg)
}

// ---------------------------------------------------------------------------------------
// Decoding
// ---------------------------------------------------------------------------------------

/// What the WebP header declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebpFeatures {
    /// Canvas width.
    pub width: u32,
    /// Canvas height.
    pub height: u32,
    /// Alpha channel present.
    pub has_alpha: bool,
    /// Animated (`ANIM`/`ANMF` chunks present).
    pub has_animation: bool,
    /// Bitstream format: 0 = undefined/mixed, 1 = lossy (VP8), 2 = lossless (VP8L).
    pub format: i32,
}

impl WebpFeatures {
    /// True when the still bitstream is VP8L.
    pub fn is_lossless(self) -> bool {
        self.format == 2
    }
    /// Human-readable bitstream name.
    pub fn format_name(self) -> &'static str {
        match self.format {
            1 => "lossy VP8",
            2 => "lossless VP8L",
            _ => "mixed/undefined",
        }
    }
}

/// Read the WebP header without decoding pixels.
pub fn features(data: &[u8]) -> DoResult<WebpFeatures> {
    let mut f = std::mem::MaybeUninit::<w::WebPBitstreamFeatures>::zeroed();
    // SAFETY: `WebPGetFeatures` only writes into `f` and reads `data[..len]`; both are
    // valid for the duration of the call. The wrapper supplies the decoder ABI version.
    let status = unsafe { w::WebPGetFeatures(data.as_ptr(), data.len(), f.as_mut_ptr()) };
    if status != w::VP8StatusCode::VP8_STATUS_OK {
        return Err(err(format!(
            "WebP header could not be parsed ({})",
            vp8_status_name(status)
        )));
    }
    // SAFETY: libwebp reported success, so every field of `f` was written.
    let f = unsafe { f.assume_init() };
    Ok(WebpFeatures {
        width: f.width.max(0) as u32,
        height: f.height.max(0) as u32,
        has_alpha: f.has_alpha != 0,
        has_animation: f.has_animation != 0,
        format: f.format,
    })
}

fn vp8_status_name(s: w::VP8StatusCode) -> &'static str {
    use w::VP8StatusCode as S;
    match s {
        S::VP8_STATUS_OK => "ok",
        S::VP8_STATUS_OUT_OF_MEMORY => "out of memory",
        S::VP8_STATUS_INVALID_PARAM => "invalid parameter",
        S::VP8_STATUS_BITSTREAM_ERROR => "bitstream error",
        S::VP8_STATUS_UNSUPPORTED_FEATURE => "unsupported feature",
        S::VP8_STATUS_SUSPENDED => "suspended",
        S::VP8_STATUS_USER_ABORT => "aborted",
        S::VP8_STATUS_NOT_ENOUGH_DATA => "not enough data",
    }
}

/// Decode a still WebP to straight-alpha RGBA8.
///
/// `WebPDecodeRGBAInto` writes into a caller-owned buffer, so the caller's
/// [`crate::limits`] check governs the only allocation.
pub fn decode_rgba(data: &[u8], width: u32, height: u32) -> DoResult<Vec<u8>> {
    let stride = width as usize * 4;
    let size = stride
        .checked_mul(height as usize)
        .ok_or_else(|| err("WebP dimensions overflow the address space"))?;
    let mut out = vec![0u8; size];
    // SAFETY: `out` is exactly `stride * height` bytes and outlives the call; libwebp
    // writes at most that many bytes and never retains the pointer.
    let p = unsafe {
        w::WebPDecodeRGBAInto(
            data.as_ptr(),
            data.len(),
            out.as_mut_ptr(),
            out.len(),
            stride as c_int,
        )
    };
    if p.is_null() {
        return Err(err("WebP still image could not be decoded"));
    }
    Ok(out)
}

/// One animation frame as produced by [`decode_animation`].
#[derive(Debug, Clone)]
pub struct WebpAnimFrame {
    /// Full-canvas RGBA8 samples (the animation decoder composites for us).
    pub rgba: Vec<u8>,
    /// Presentation timestamp in milliseconds (end of this frame).
    pub timestamp_ms: i32,
    /// Duration in milliseconds, derived from consecutive timestamps.
    pub duration_ms: f64,
    /// Per-frame blend method from the demuxer ("over" or "source").
    pub blend: String,
    /// Per-frame disposal from the demuxer ("none" or "background").
    pub dispose: String,
    /// Sub-rectangle as stored, for reporting.
    pub rect: (u32, u32, u32, u32),
}

/// Animation summary.
#[derive(Debug, Clone)]
pub struct WebpAnimation {
    /// Canvas width.
    pub canvas_width: u32,
    /// Canvas height.
    pub canvas_height: u32,
    /// Loop count (0 = forever).
    pub loop_count: u32,
    /// Background colour as stored (BGRA packed), for reporting only.
    pub background: u32,
    /// Frames, composited to the full canvas.
    pub frames: Vec<WebpAnimFrame>,
}

/// RAII wrapper around a `WebPDemuxer`.
struct Demuxer {
    ptr: *mut w::WebPDemuxer,
}

impl Demuxer {
    fn new(data: &w::WebPData) -> DoResult<Self> {
        // SAFETY: `WebPDemux` has no safe wrapper in this crate version; the C inline is
        // `WebPDemuxInternal(data, 0, NULL, WEBP_DEMUX_ABI_VERSION)`. `data` points at a
        // slice that outlives this demuxer (enforced by the caller's borrow).
        let ptr = unsafe {
            w::WebPDemuxInternal(
                data as *const w::WebPData,
                0,
                std::ptr::null_mut(),
                w::WEBP_DEMUX_ABI_VERSION as c_int,
            )
        };
        if ptr.is_null() {
            Err(err("WebP container could not be demuxed"))
        } else {
            Ok(Self { ptr })
        }
    }

    fn get(&self, feature: w::WebPFormatFeature) -> u32 {
        // SAFETY: valid demuxer; the call only reads parsed header state.
        unsafe { w::WebPDemuxGetI(self.ptr, feature) }
    }

    /// Per-frame rectangles, blend and dispose methods, read from the container.
    fn frame_infos(&self) -> Vec<(u32, u32, u32, u32, String, String, i32)> {
        let count = self.get(w::WebPFormatFeature::WEBP_FF_FRAME_COUNT);
        let mut out = Vec::with_capacity(count as usize);
        for i in 1..=count {
            let mut it = std::mem::MaybeUninit::<w::WebPIterator>::zeroed();
            // SAFETY: `WebPDemuxGetFrame` fills `it` for a valid frame number and returns
            // 0 otherwise; the iterator is released before the loop continues.
            let ok = unsafe { w::WebPDemuxGetFrame(self.ptr, i as c_int, it.as_mut_ptr()) };
            if ok == 0 {
                break;
            }
            // SAFETY: the call returned success, so `it` is initialised.
            let mut it = unsafe { it.assume_init() };
            out.push((
                it.x_offset.max(0) as u32,
                it.y_offset.max(0) as u32,
                it.width.max(0) as u32,
                it.height.max(0) as u32,
                match it.blend_method {
                    w::WebPMuxAnimBlend::WEBP_MUX_BLEND => "over".to_string(),
                    w::WebPMuxAnimBlend::WEBP_MUX_NO_BLEND => "source".to_string(),
                },
                match it.dispose_method {
                    w::WebPMuxAnimDispose::WEBP_MUX_DISPOSE_NONE => "none".to_string(),
                    w::WebPMuxAnimDispose::WEBP_MUX_DISPOSE_BACKGROUND => "background".to_string(),
                },
                it.duration,
            ));
            // SAFETY: `it` was filled by `WebPDemuxGetFrame` and is released exactly once.
            unsafe { w::WebPDemuxReleaseIterator(&mut it) };
        }
        out
    }

    /// Copy a named chunk out of the container.
    fn chunk(&self, fourcc: &[u8; 4]) -> Option<Vec<u8>> {
        let name = [
            fourcc[0] as i8,
            fourcc[1] as i8,
            fourcc[2] as i8,
            fourcc[3] as i8,
            0,
        ];
        let mut it = std::mem::MaybeUninit::<w::WebPChunkIterator>::zeroed();
        // SAFETY: `name` is a NUL-terminated 4-character FourCC; the iterator is released
        // on both paths below.
        let ok =
            unsafe { w::WebPDemuxGetChunk(self.ptr, name.as_ptr().cast(), 1, it.as_mut_ptr()) };
        if ok == 0 {
            return None;
        }
        // SAFETY: success means `it` is initialised.
        let mut it = unsafe { it.assume_init() };
        let out = if it.chunk.bytes.is_null() || it.chunk.size == 0 {
            None
        } else {
            // SAFETY: libwebp guarantees `bytes[..size]` is readable while the iterator is
            // held; the data is copied before release.
            Some(unsafe { std::slice::from_raw_parts(it.chunk.bytes, it.chunk.size).to_vec() })
        };
        // SAFETY: released exactly once, after the copy.
        unsafe { w::WebPDemuxReleaseChunkIterator(&mut it) };
        out
    }
}

impl Drop for Demuxer {
    fn drop(&mut self) {
        // SAFETY: we own the only reference.
        unsafe { w::WebPDemuxDelete(self.ptr) }
    }
}

/// RAII wrapper around a `WebPAnimDecoder`.
struct AnimDecoder {
    ptr: *mut w::WebPAnimDecoder,
}

impl AnimDecoder {
    fn new(data: &w::WebPData) -> DoResult<Self> {
        let mut opts = std::mem::MaybeUninit::<w::WebPAnimDecoderOptions>::zeroed();
        // SAFETY: the crate's wrapper supplies `WEBP_DEMUX_ABI_VERSION`, the correct
        // constant for the demux/anim-decode family.
        let ok = unsafe { w::WebPAnimDecoderOptionsInit(opts.as_mut_ptr()) };
        if ok == 0 {
            return Err(DoError::internal(
                "WebPAnimDecoderOptionsInit rejected the ABI version",
            ));
        }
        // SAFETY: initialised above.
        let mut opts = unsafe { opts.assume_init() };
        opts.color_mode = w::WEBP_CSP_MODE::MODE_RGBA; // straight alpha, not premultiplied
        opts.use_threads = 1;
        // SAFETY: `data` outlives this decoder; `opts` is fully initialised.
        let ptr = unsafe { w::WebPAnimDecoderNew(data as *const w::WebPData, &opts as *const _) };
        if ptr.is_null() {
            Err(err("WebP animation could not be opened"))
        } else {
            Ok(Self { ptr })
        }
    }

    fn info(&self) -> DoResult<w::WebPAnimInfo> {
        let mut info = std::mem::MaybeUninit::<w::WebPAnimInfo>::zeroed();
        // SAFETY: valid decoder; the call only writes `info`.
        let ok = unsafe { w::WebPAnimDecoderGetInfo(self.ptr, info.as_mut_ptr()) };
        if ok == 0 {
            return Err(err("WebP animation info could not be read"));
        }
        // SAFETY: success means every field was written.
        Ok(unsafe { info.assume_init() })
    }

    fn has_more(&self) -> bool {
        // SAFETY: valid decoder; pure query.
        unsafe { w::WebPAnimDecoderHasMoreFrames(self.ptr) != 0 }
    }

    /// Decode the next composited frame. The buffer libwebp returns is owned by the
    /// decoder and only valid until the next call, so it is copied immediately.
    fn next(&mut self, canvas_bytes: usize) -> DoResult<(Vec<u8>, i32)> {
        let mut buf: *mut u8 = std::ptr::null_mut();
        let mut ts: c_int = 0;
        // SAFETY: valid decoder; libwebp writes a pointer to its internal canvas and the
        // timestamp. The pointer is not retained past the copy below.
        let ok = unsafe { w::WebPAnimDecoderGetNext(self.ptr, &mut buf, &mut ts) };
        if ok == 0 || buf.is_null() {
            return Err(err("a WebP animation frame could not be decoded"));
        }
        // SAFETY: the decoder's canvas is exactly `canvas_width * canvas_height * 4`
        // bytes (RGBA mode), which is what the caller passes as `canvas_bytes`.
        let slice = unsafe { std::slice::from_raw_parts(buf, canvas_bytes) };
        Ok((slice.to_vec(), ts))
    }
}

impl Drop for AnimDecoder {
    fn drop(&mut self) {
        // SAFETY: we own the only reference.
        unsafe { w::WebPAnimDecoderDelete(self.ptr) }
    }
}

fn as_webp_data(data: &[u8]) -> w::WebPData {
    w::WebPData {
        bytes: data.as_ptr(),
        size: data.len(),
    }
}

/// Decode an animated WebP, compositing each frame onto the canvas.
pub fn decode_animation(data: &[u8], cancel: &dyn Fn() -> bool) -> DoResult<WebpAnimation> {
    let wd = as_webp_data(data);
    let demux = Demuxer::new(&wd)?;
    let infos = demux.frame_infos();
    let mut dec = AnimDecoder::new(&wd)?;
    let info = dec.info()?;
    let canvas_bytes = info.canvas_width as usize * info.canvas_height as usize * 4;
    let mut frames: Vec<WebpAnimFrame> = Vec::with_capacity(info.frame_count as usize);
    let mut prev_ts = 0i32;
    while dec.has_more() {
        crate::api::check_cancel(cancel)?;
        let (rgba, ts) = dec.next(canvas_bytes)?;
        let i = frames.len();
        let (x, y, fw, fh, blend, dispose, stored_duration) = infos.get(i).cloned().unwrap_or((
            0,
            0,
            info.canvas_width,
            info.canvas_height,
            "over".into(),
            "none".into(),
            ts - prev_ts,
        ));
        // Prefer the container's own per-frame duration; fall back to the timestamp delta.
        let duration = if stored_duration > 0 {
            stored_duration as f64
        } else {
            (ts - prev_ts).max(0) as f64
        };
        frames.push(WebpAnimFrame {
            rgba,
            timestamp_ms: ts,
            duration_ms: duration,
            blend,
            dispose,
            rect: (x, y, fw, fh),
        });
        prev_ts = ts;
    }
    if frames.is_empty() {
        return Err(err("WebP animation contains no frames"));
    }
    Ok(WebpAnimation {
        canvas_width: info.canvas_width,
        canvas_height: info.canvas_height,
        loop_count: info.loop_count,
        background: info.bgcolor,
        frames,
    })
}

/// Read the ICC/EXIF/XMP chunks from a WebP container.
pub fn read_metadata(data: &[u8]) -> DoResult<MetadataBlobs> {
    let wd = as_webp_data(data);
    let demux = Demuxer::new(&wd)?;
    Ok(MetadataBlobs {
        icc: demux.chunk(b"ICCP"),
        exif: demux.chunk(b"EXIF"),
        xmp: demux.chunk(b"XMP "),
        iptc: None,
        native_text: Vec::new(),
    })
}

// ---------------------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------------------

/// Every `WebPConfig` field this app exposes, already validated by the caller.
#[derive(Debug, Clone)]
pub struct WebpConfigRequest {
    /// `WebPConfig.lossless`.
    pub lossless: bool,
    /// `WebPConfig.quality`.
    pub quality: f32,
    /// `WebPConfig.method`.
    pub method: i32,
    /// `WebPPreset` applied first by `WebPConfigInitInternal`.
    pub preset: w::WebPPreset,
    /// `WebPConfigLosslessPreset(level)` applied after the preset, before the explicit
    /// fields. `None` skips it.
    pub lossless_preset: Option<i32>,
    /// `WebPConfig.near_lossless`.
    pub near_lossless: i32,
    /// `WebPConfig.exact`.
    pub exact: bool,
    /// `WebPConfig.use_sharp_yuv`.
    pub use_sharp_yuv: bool,
    /// `WebPConfig.sns_strength`.
    pub sns_strength: i32,
    /// `WebPConfig.filter_strength`.
    pub filter_strength: i32,
    /// `WebPConfig.filter_sharpness`.
    pub filter_sharpness: i32,
    /// `WebPConfig.filter_type` (1 = strong, 0 = simple).
    pub filter_type: i32,
    /// `WebPConfig.autofilter`.
    pub autofilter: bool,
    /// `WebPConfig.alpha_compression`.
    pub alpha_compression: i32,
    /// `WebPConfig.alpha_filtering`.
    pub alpha_filtering: i32,
    /// `WebPConfig.alpha_quality`.
    pub alpha_quality: i32,
    /// `WebPConfig.pass`.
    pub pass: i32,
    /// `WebPConfig.segments`.
    pub segments: i32,
    /// `WebPConfig.target_size`.
    pub target_size: i32,
    /// `WebPConfig.thread_level`.
    pub thread_level: i32,
}

fn build_config(req: &WebpConfigRequest) -> DoResult<w::WebPConfig> {
    let mut cfg = std::mem::MaybeUninit::<w::WebPConfig>::zeroed();
    /// libwebp's own default quality, used only to get a valid struct out of the
    /// initialiser; the caller's value is assigned and validated separately below.
    const LIBWEBP_DEFAULT_QUALITY: f32 = 75.0;
    // SAFETY: `WebPConfigInitInternal` writes every field of `cfg`. The encoder ABI
    // constant is the correct one here (the crate's `WebPInitConfig` wrapper passes the
    // decoder constant, which happens to have the same value; this call is explicit).
    //
    // The quality handed to the initialiser is libwebp's own default: `WebPConfigInit*`
    // ends with a `WebPValidateConfig` call and returns 0 for an out-of-range quality
    // just as it does for an ABI mismatch, which would report a caller's bad `quality`
    // as an internal error. The requested quality is assigned below and validated once,
    // by `WebPValidateConfig`, so it is reported as a parameter problem instead. The
    // preset only sets `sns_strength`/`filter_*`, so the substituted quality does not
    // change what the preset does.
    let ok = unsafe {
        w::WebPConfigInitInternal(
            cfg.as_mut_ptr(),
            req.preset,
            LIBWEBP_DEFAULT_QUALITY,
            w::WEBP_ENCODER_ABI_VERSION as c_int,
        )
    };
    if ok == 0 {
        return Err(DoError::internal(
            "WebPConfigInitInternal rejected the encoder ABI version",
        ));
    }
    // SAFETY: initialised above.
    let mut cfg = unsafe { cfg.assume_init() };

    if let Some(level) = req.lossless_preset {
        // SAFETY: `cfg` is initialised; the function only writes into it.
        let ok = unsafe { w::WebPConfigLosslessPreset(&mut cfg, level) };
        if ok == 0 {
            return Err(DoError::new(
                ErrorCode::ParameterOutOfRange,
                format!("WebP lossless preset {level} is outside 0–9"),
            ));
        }
    }

    cfg.lossless = i32::from(req.lossless);
    cfg.quality = req.quality;
    cfg.method = req.method;
    cfg.near_lossless = req.near_lossless;
    cfg.exact = i32::from(req.exact);
    cfg.use_sharp_yuv = i32::from(req.use_sharp_yuv);
    cfg.sns_strength = req.sns_strength;
    cfg.filter_strength = req.filter_strength;
    cfg.filter_sharpness = req.filter_sharpness;
    cfg.filter_type = req.filter_type;
    cfg.autofilter = i32::from(req.autofilter);
    cfg.alpha_compression = req.alpha_compression;
    cfg.alpha_filtering = req.alpha_filtering;
    cfg.alpha_quality = req.alpha_quality;
    cfg.pass = req.pass;
    cfg.segments = req.segments;
    cfg.target_size = req.target_size;
    cfg.thread_level = req.thread_level;

    // SAFETY: `cfg` is fully initialised; the validator only reads it.
    if unsafe { w::WebPValidateConfig(&cfg) } == 0 {
        return Err(DoError::new(
            ErrorCode::IncompatibleParameters,
            "libwebp rejected this combination of WebP encoder settings",
        )
        .with_detail(format!("{req:?}"))
        .with_suggestion("Check quality, method, segments, passes and alpha ranges"));
    }
    Ok(cfg)
}

/// RAII wrapper around a `WebPPicture` that owns its sample memory.
struct Picture {
    pic: w::WebPPicture,
}

impl Picture {
    /// Import straight-alpha RGBA8 samples into an ARGB picture.
    fn from_rgba(rgba: &[u8], width: u32, height: u32) -> DoResult<Self> {
        if width == 0 || height == 0 {
            return Err(DoError::new(
                ErrorCode::MalformedInput,
                "WebP cannot encode a zero-sized image",
            ));
        }
        if width > WEBP_MAX_DIMENSION || height > WEBP_MAX_DIMENSION {
            return Err(DoError::new(
                ErrorCode::UnsupportedByFormat,
                format!(
                    "WebP stores at most {WEBP_MAX_DIMENSION}x{WEBP_MAX_DIMENSION} pixels; this image is {width}x{height}"
                ),
            )
            .with_suggestion("Choose PNG, JPEG XL, AVIF or TIFF for larger images"));
        }
        let expected = width as usize * height as usize * 4;
        if rgba.len() != expected {
            return Err(DoError::internal(format!(
                "WebP import got {} bytes, {expected} expected",
                rgba.len()
            )));
        }
        let mut pic = std::mem::MaybeUninit::<w::WebPPicture>::zeroed();
        // SAFETY: `WebPPictureInitInternal` writes every field.
        let ok = unsafe {
            w::WebPPictureInitInternal(pic.as_mut_ptr(), w::WEBP_ENCODER_ABI_VERSION as c_int)
        };
        if ok == 0 {
            return Err(DoError::internal(
                "WebPPictureInitInternal rejected the encoder ABI version",
            ));
        }
        // SAFETY: initialised above.
        let mut pic = unsafe { pic.assume_init() };
        pic.use_argb = 1; // required for lossless and for exact alpha handling
        pic.width = width as c_int;
        pic.height = height as c_int;
        // SAFETY: `pic` is initialised with the right dimensions and `rgba` holds
        // `width * 4 * height` bytes; libwebp copies the samples into its own buffer.
        let ok = unsafe { w::WebPPictureImportRGBA(&mut pic, rgba.as_ptr(), (width as c_int) * 4) };
        if ok == 0 {
            // SAFETY: freeing a picture whose import failed is the documented cleanup.
            unsafe { w::WebPPictureFree(&mut pic) };
            return Err(DoError::new(
                ErrorCode::Internal,
                "libwebp could not allocate the picture buffer",
            ));
        }
        Ok(Self { pic })
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        // SAFETY: `WebPPictureFree` is idempotent on an initialised picture and we own it.
        unsafe { w::WebPPictureFree(&mut self.pic) }
    }
}

/// RAII wrapper around a `WebPMemoryWriter`.
struct MemoryWriter {
    mw: w::WebPMemoryWriter,
}

impl MemoryWriter {
    fn new() -> Self {
        let mut mw = std::mem::MaybeUninit::<w::WebPMemoryWriter>::zeroed();
        // SAFETY: `WebPMemoryWriterInit` writes every field.
        unsafe { w::WebPMemoryWriterInit(mw.as_mut_ptr()) };
        Self {
            // SAFETY: initialised above.
            mw: unsafe { mw.assume_init() },
        }
    }

    fn take(&mut self) -> Vec<u8> {
        if self.mw.mem.is_null() || self.mw.size == 0 {
            return Vec::new();
        }
        // SAFETY: libwebp guarantees `mem[..size]` while the writer is alive.
        unsafe { std::slice::from_raw_parts(self.mw.mem, self.mw.size).to_vec() }
    }
}

impl Drop for MemoryWriter {
    fn drop(&mut self) {
        // SAFETY: releases the buffer libwebp allocated; safe on a zeroed writer too.
        unsafe { w::WebPMemoryWriterClear(&mut self.mw) }
    }
}

/// Encode one still RGBA8 image.
pub fn encode_still(
    rgba: &[u8],
    width: u32,
    height: u32,
    req: &WebpConfigRequest,
) -> DoResult<Vec<u8>> {
    let cfg = build_config(req)?;
    let mut picture = Picture::from_rgba(rgba, width, height)?;
    let mut writer = MemoryWriter::new();
    picture.pic.writer = Some(w::WebPMemoryWrite);
    picture.pic.custom_ptr = (&mut writer.mw) as *mut w::WebPMemoryWriter as *mut _;
    // SAFETY: `cfg` was validated, `picture` holds an imported ARGB buffer, and
    // `custom_ptr` points at `writer.mw`, which outlives the call (both locals live to the
    // end of this function).
    let ok = unsafe { w::WebPEncode(&cfg, &mut picture.pic) };
    if ok == 0 {
        let code = picture.pic.error_code;
        return Err(DoError::new(
            ErrorCode::Internal,
            format!("libwebp encoding failed ({code:?})"),
        ));
    }
    let bytes = writer.take();
    if bytes.is_empty() {
        return Err(DoError::internal("libwebp produced an empty bitstream"));
    }
    Ok(bytes)
}

/// One frame handed to [`encode_animation`].
#[derive(Debug, Clone)]
pub struct WebpEncodeFrame<'a> {
    /// Full-canvas straight-alpha RGBA8 samples.
    pub rgba: &'a [u8],
    /// Presentation timestamp in milliseconds for the **start** of this frame.
    pub timestamp_ms: i32,
}

/// Animation encoder options.
#[derive(Debug, Clone, Copy)]
pub struct WebpAnimOptions {
    /// `WebPAnimEncoderOptions.kmin`.
    pub kmin: i32,
    /// `WebPAnimEncoderOptions.kmax`.
    pub kmax: i32,
    /// `WebPAnimEncoderOptions.allow_mixed`.
    pub allow_mixed: bool,
    /// `WebPAnimEncoderOptions.minimize_size`.
    pub minimize_size: bool,
    /// `WebPMuxAnimParams.loop_count`.
    pub loop_count: i32,
    /// `WebPMuxAnimParams.bgcolor` (BGRA packed).
    pub background: u32,
}

/// RAII wrapper around a `WebPAnimEncoder`.
struct AnimEncoder {
    ptr: *mut w::WebPAnimEncoder,
}

impl AnimEncoder {
    fn new(width: i32, height: i32, opts: &WebpAnimOptions) -> DoResult<Self> {
        let mut o = std::mem::MaybeUninit::<w::WebPAnimEncoderOptions>::zeroed();
        // SAFETY: the animation *encoder* lives in the mux library, so the correct ABI
        // constant is `WEBP_MUX_ABI_VERSION`; passing the demux constant returns NULL.
        let ok = unsafe {
            w::WebPAnimEncoderOptionsInitInternal(o.as_mut_ptr(), w::WEBP_MUX_ABI_VERSION as c_int)
        };
        if ok == 0 {
            return Err(DoError::internal(
                "WebPAnimEncoderOptionsInitInternal rejected the mux ABI version",
            ));
        }
        // SAFETY: initialised above.
        let mut o = unsafe { o.assume_init() };
        o.kmin = opts.kmin;
        o.kmax = opts.kmax;
        o.allow_mixed = i32::from(opts.allow_mixed);
        o.minimize_size = i32::from(opts.minimize_size);
        o.anim_params.loop_count = opts.loop_count;
        o.anim_params.bgcolor = opts.background;
        o.verbose = 0;
        // SAFETY: `o` is fully initialised and only read during the call.
        let ptr = unsafe {
            w::WebPAnimEncoderNewInternal(
                width,
                height,
                &o as *const _,
                w::WEBP_MUX_ABI_VERSION as c_int,
            )
        };
        if ptr.is_null() {
            Err(DoError::new(
                ErrorCode::IncompatibleParameters,
                "libwebp rejected the animation encoder options",
            )
            .with_detail(format!("{opts:?} for {width}x{height}")))
        } else {
            Ok(Self { ptr })
        }
    }

    fn error(&self) -> String {
        // SAFETY: valid encoder; the returned pointer is a static C string owned by
        // libwebp and is copied immediately.
        unsafe {
            let p = w::WebPAnimEncoderGetError(self.ptr);
            if p.is_null() {
                String::new()
            } else {
                std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        }
    }
}

impl Drop for AnimEncoder {
    fn drop(&mut self) {
        // SAFETY: we own the only reference.
        unsafe { w::WebPAnimEncoderDelete(self.ptr) }
    }
}

/// Encode an animated WebP.
///
/// Each frame is added with its own start timestamp; libwebp derives per-frame durations
/// from consecutive timestamps, so the final `end_timestamp_ms` fixes the last frame's
/// duration and must be supplied.
pub fn encode_animation(
    frames: &[WebpEncodeFrame<'_>],
    width: u32,
    height: u32,
    end_timestamp_ms: i32,
    cfg_req: &WebpConfigRequest,
    anim: &WebpAnimOptions,
    cancel: &dyn Fn() -> bool,
) -> DoResult<Vec<u8>> {
    if frames.is_empty() {
        return Err(DoError::new(
            ErrorCode::IncompatibleParameters,
            "animated WebP output needs at least one frame",
        ));
    }
    let cfg = build_config(cfg_req)?;
    let enc = AnimEncoder::new(width as c_int, height as c_int, anim)?;
    for f in frames {
        crate::api::check_cancel(cancel)?;
        let mut pic = Picture::from_rgba(f.rgba, width, height)?;
        // SAFETY: the encoder, picture and config are all valid; libwebp copies the frame
        // into its own state and does not retain `pic`.
        let ok = unsafe { w::WebPAnimEncoderAdd(enc.ptr, &mut pic.pic, f.timestamp_ms, &cfg) };
        if ok == 0 {
            return Err(DoError::new(
                ErrorCode::Internal,
                "libwebp could not add a WebP animation frame",
            )
            .with_detail(enc.error()));
        }
    }
    // A final NULL frame with the end timestamp closes the animation and fixes the last
    // frame's duration.
    // SAFETY: passing a null frame is the documented way to flush the encoder.
    let ok =
        unsafe { w::WebPAnimEncoderAdd(enc.ptr, std::ptr::null_mut(), end_timestamp_ms, &cfg) };
    if ok == 0 {
        return Err(DoError::new(
            ErrorCode::Internal,
            "libwebp could not finalise the WebP animation",
        )
        .with_detail(enc.error()));
    }
    let mut out = w::WebPData::default();
    // SAFETY: `out` is a zeroed `WebPData`; on success libwebp fills it with a buffer it
    // allocated, which we copy and then release with `WebPDataClear`.
    let ok = unsafe { w::WebPAnimEncoderAssemble(enc.ptr, &mut out) };
    if ok == 0 {
        return Err(DoError::new(
            ErrorCode::Internal,
            "libwebp could not assemble the WebP animation",
        )
        .with_detail(enc.error()));
    }
    let bytes = if out.bytes.is_null() || out.size == 0 {
        Vec::new()
    } else {
        // SAFETY: assemble succeeded, so `bytes[..size]` is a valid allocation.
        unsafe { std::slice::from_raw_parts(out.bytes, out.size).to_vec() }
    };
    // SAFETY: releases the buffer assemble allocated; called exactly once.
    unsafe { w::WebPDataClear(&mut out) };
    if bytes.is_empty() {
        return Err(DoError::internal("libwebp produced an empty animation"));
    }
    Ok(bytes)
}

/// RAII wrapper around a `WebPMux`.
struct Mux {
    ptr: *mut w::WebPMux,
}

impl Mux {
    fn from_bitstream(data: &[u8]) -> DoResult<Self> {
        let wd = as_webp_data(data);
        // SAFETY: `WebPMuxCreate` has no wrapper; the C inline passes
        // `WEBP_MUX_ABI_VERSION`. `copy_data = 1` makes libwebp own a copy, so `data`
        // need not outlive the mux.
        let ptr = unsafe {
            w::WebPMuxCreateInternal(
                &wd as *const w::WebPData,
                1,
                w::WEBP_MUX_ABI_VERSION as c_int,
            )
        };
        if ptr.is_null() {
            Err(err("WebP bitstream could not be opened for muxing"))
        } else {
            Ok(Self { ptr })
        }
    }
}

impl Drop for Mux {
    fn drop(&mut self) {
        // SAFETY: we own the only reference.
        unsafe { w::WebPMuxDelete(self.ptr) }
    }
}

fn mux_ok(e: w::WebPMuxError, what: &str) -> DoResult<()> {
    if e == w::WebPMuxError::WEBP_MUX_OK {
        Ok(())
    } else {
        Err(DoError::new(
            ErrorCode::Internal,
            format!("libwebp mux error while {what}: {e:?}"),
        ))
    }
}

/// Attach ICC/EXIF/XMP chunks to a finished WebP bitstream.
///
/// Returns the new bitstream and the list of kinds written. WebP carries all three, so a
/// caller only sees a refusal when a blob is empty.
pub fn attach_metadata(
    bitstream: &[u8],
    blobs: &MetadataBlobs,
) -> DoResult<(Vec<u8>, Vec<do_types::capability::MetadataKind>)> {
    use do_types::capability::MetadataKind;
    if blobs.icc.is_none() && blobs.exif.is_none() && blobs.xmp.is_none() {
        return Ok((bitstream.to_vec(), Vec::new()));
    }
    let mux = Mux::from_bitstream(bitstream)?;
    let mut written = Vec::new();
    let mut set = |fourcc: &[u8; 4], data: &[u8], kind: MetadataKind| -> DoResult<()> {
        if data.is_empty() {
            return Ok(());
        }
        let name = [
            fourcc[0] as i8,
            fourcc[1] as i8,
            fourcc[2] as i8,
            fourcc[3] as i8,
            0,
        ];
        let wd = as_webp_data(data);
        // SAFETY: `name` is a NUL-terminated FourCC and `copy_data = 1` makes libwebp copy
        // the payload, so `data` need not outlive the call.
        let e = unsafe {
            w::WebPMuxSetChunk(mux.ptr, name.as_ptr().cast(), &wd as *const w::WebPData, 1)
        };
        mux_ok(e, "setting a metadata chunk")?;
        written.push(kind);
        Ok(())
    };
    if let Some(icc) = &blobs.icc {
        set(b"ICCP", icc, MetadataKind::Icc)?;
    }
    if let Some(exif) = &blobs.exif {
        set(b"EXIF", exif, MetadataKind::Exif)?;
    }
    if let Some(xmp) = &blobs.xmp {
        set(b"XMP ", xmp, MetadataKind::Xmp)?;
    }
    let mut out = w::WebPData::default();
    // SAFETY: `out` is zeroed; assemble fills it with an allocation we copy and release.
    let e = unsafe { w::WebPMuxAssemble(mux.ptr, &mut out) };
    mux_ok(e, "assembling the container")?;
    let bytes = if out.bytes.is_null() || out.size == 0 {
        Vec::new()
    } else {
        // SAFETY: assemble succeeded.
        unsafe { std::slice::from_raw_parts(out.bytes, out.size).to_vec() }
    };
    // SAFETY: released exactly once, after the copy.
    unsafe { w::WebPDataClear(&mut out) };
    if bytes.is_empty() {
        return Err(DoError::internal(
            "libwebp produced an empty container while attaching metadata",
        ));
    }
    Ok((bytes, written))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checker(w: u32, h: u32) -> Vec<u8> {
        let mut v = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let on = (x / 3 + y / 3) % 2 == 0;
                v.extend_from_slice(&[
                    if on { 240 } else { 12 },
                    (x * 7 % 256) as u8,
                    (y * 11 % 256) as u8,
                    255,
                ]);
            }
        }
        v
    }

    fn default_req(lossless: bool) -> WebpConfigRequest {
        WebpConfigRequest {
            lossless,
            quality: if lossless { 100.0 } else { 80.0 },
            method: 4,
            preset: w::WebPPreset::WEBP_PRESET_DEFAULT,
            lossless_preset: None,
            near_lossless: 100,
            exact: lossless,
            use_sharp_yuv: false,
            sns_strength: 50,
            filter_strength: 60,
            filter_sharpness: 0,
            filter_type: 1,
            autofilter: false,
            alpha_compression: 1,
            alpha_filtering: 1,
            alpha_quality: 100,
            pass: 1,
            segments: 4,
            target_size: 0,
            thread_level: 0,
        }
    }

    #[test]
    fn versions_are_probed_not_hard_coded() {
        for v in [
            encoder_version(),
            decoder_version(),
            mux_version(),
            demux_version(),
        ] {
            assert_eq!(v.split('.').count(), 3, "{v}");
            assert!(v.split('.').all(|p| p.parse::<u32>().is_ok()), "{v}");
        }
    }

    #[test]
    fn lossless_still_round_trip_is_sample_exact() {
        let (w0, h0) = (33u32, 17u32);
        let src = checker(w0, h0);
        let bytes = encode_still(&src, w0, h0, &default_req(true)).unwrap();
        let f = features(&bytes).unwrap();
        assert_eq!((f.width, f.height), (w0, h0));
        assert!(f.is_lossless(), "{f:?}");
        let back = decode_rgba(&bytes, f.width, f.height).unwrap();
        assert_eq!(back, src);
    }

    #[test]
    fn exact_preserves_rgb_under_zero_alpha() {
        let (w0, h0) = (4u32, 4u32);
        // Hidden colour under fully transparent pixels.
        let mut src = vec![0u8; (w0 * h0 * 4) as usize];
        for (i, px) in src.chunks_exact_mut(4).enumerate() {
            px[0] = 200;
            px[1] = 100;
            px[2] = 50;
            px[3] = if i % 2 == 0 { 0 } else { 255 };
        }
        let mut req = default_req(true);
        req.exact = true;
        let bytes = encode_still(&src, w0, h0, &req).unwrap();
        let back = decode_rgba(&bytes, w0, h0).unwrap();
        assert_eq!(back, src, "exact=true must preserve hidden RGB");

        // Without `exact`, libwebp is free to alter hidden RGB; assert only that the
        // visible pixels survive, which is the contract we advertise.
        let mut req2 = default_req(true);
        req2.exact = false;
        let bytes2 = encode_still(&src, w0, h0, &req2).unwrap();
        let back2 = decode_rgba(&bytes2, w0, h0).unwrap();
        for (i, (a, b)) in back2.chunks_exact(4).zip(src.chunks_exact(4)).enumerate() {
            if b[3] == 255 {
                assert_eq!(a, b, "visible pixel {i} changed under lossless");
            }
        }
    }

    #[test]
    fn lossy_quality_changes_the_output_size_for_a_noisy_image() {
        let (w0, h0) = (64u32, 64u32);
        let mut src = Vec::with_capacity((w0 * h0 * 4) as usize);
        let mut s: u32 = 0x1234_5678;
        for _ in 0..(w0 * h0) {
            for _ in 0..3 {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                src.push((s >> 24) as u8);
            }
            src.push(255);
        }
        let mut low = default_req(false);
        low.quality = 10.0;
        let mut high = default_req(false);
        high.quality = 95.0;
        let a = encode_still(&src, w0, h0, &low).unwrap();
        let b = encode_still(&src, w0, h0, &high).unwrap();
        assert!(
            b.len() > a.len(),
            "quality 95 ({}) should exceed quality 10 ({})",
            b.len(),
            a.len()
        );
    }

    #[test]
    fn invalid_config_is_rejected_by_libwebp() {
        let mut req = default_req(false);
        req.quality = 500.0;
        let e = encode_still(&checker(4, 4), 4, 4, &req).unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);

        let mut req = default_req(false);
        req.lossless_preset = Some(42);
        let e = encode_still(&checker(4, 4), 4, 4, &req).unwrap_err();
        assert_eq!(e.code, ErrorCode::ParameterOutOfRange);
    }

    #[test]
    fn oversized_images_are_refused_by_format() {
        let e = Picture::from_rgba(&[], WEBP_MAX_DIMENSION + 1, 1)
            .err()
            .expect("oversized picture must be rejected");
        assert_eq!(e.code, ErrorCode::UnsupportedByFormat);
    }

    #[test]
    fn malformed_input_is_reported_not_panicked() {
        assert_eq!(features(&[]).unwrap_err().code, ErrorCode::MalformedInput);
        assert_eq!(
            features(b"RIFF\0\0\0\0WEBPVP8 junk").unwrap_err().code,
            ErrorCode::MalformedInput
        );
        assert!(decode_rgba(b"not a webp at all", 2, 2).is_err());
        assert!(decode_animation(b"RIFF\0\0\0\0WEBP", &|| false).is_err());
    }

    #[test]
    fn animation_round_trip_preserves_timing_and_loop_count() {
        let (w0, h0) = (16u32, 16u32);
        let a = checker(w0, h0);
        let mut b = a.clone();
        b.chunks_exact_mut(4).for_each(|p| p[0] = 7);
        let frames = [
            WebpEncodeFrame {
                rgba: &a,
                timestamp_ms: 0,
            },
            WebpEncodeFrame {
                rgba: &b,
                timestamp_ms: 40,
            },
        ];
        let anim = WebpAnimOptions {
            kmin: 0,
            kmax: 0,
            allow_mixed: false,
            minimize_size: false,
            loop_count: 3,
            background: 0,
        };
        let bytes =
            encode_animation(&frames, w0, h0, 140, &default_req(true), &anim, &|| false).unwrap();
        let f = features(&bytes).unwrap();
        assert!(f.has_animation);
        let out = decode_animation(&bytes, &|| false).unwrap();
        assert_eq!(out.frames.len(), 2);
        assert_eq!(out.loop_count, 3);
        assert_eq!(out.canvas_width, w0);
        assert_eq!(out.frames[0].duration_ms, 40.0);
        assert_eq!(out.frames[1].duration_ms, 100.0);
        // Lossless animation frames must be sample-exact.
        assert_eq!(out.frames[0].rgba, a);
        assert_eq!(out.frames[1].rgba, b);
    }

    #[test]
    fn animation_encode_honours_cancellation() {
        let a = checker(8, 8);
        let frames = [WebpEncodeFrame {
            rgba: &a,
            timestamp_ms: 0,
        }];
        let anim = WebpAnimOptions {
            kmin: 0,
            kmax: 0,
            allow_mixed: false,
            minimize_size: false,
            loop_count: 0,
            background: 0,
        };
        let e =
            encode_animation(&frames, 8, 8, 40, &default_req(true), &anim, &|| true).unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
    }

    #[test]
    fn metadata_chunks_attach_and_read_back() {
        let src = checker(8, 8);
        let bytes = encode_still(&src, 8, 8, &default_req(true)).unwrap();
        let blobs = MetadataBlobs {
            icc: Some(b"icc-bytes".to_vec()),
            exif: Some(b"II*\0\x08\0\0\0".to_vec()),
            xmp: Some(b"<x:xmpmeta/>".to_vec()),
            iptc: None,
            native_text: Vec::new(),
        };
        let (with_meta, written) = attach_metadata(&bytes, &blobs).unwrap();
        assert_eq!(written.len(), 3);
        let read = read_metadata(&with_meta).unwrap();
        assert_eq!(read.icc.as_deref(), Some(b"icc-bytes".as_ref()));
        assert_eq!(read.exif.as_deref(), Some(b"II*\0\x08\0\0\0".as_ref()));
        assert_eq!(read.xmp.as_deref(), Some(b"<x:xmpmeta/>".as_ref()));
        // Pixels must survive the mux untouched.
        let f = features(&with_meta).unwrap();
        assert_eq!(decode_rgba(&with_meta, f.width, f.height).unwrap(), src);
    }

    #[test]
    fn attaching_nothing_returns_the_input_unchanged() {
        let src = checker(4, 4);
        let bytes = encode_still(&src, 4, 4, &default_req(true)).unwrap();
        let (out, written) = attach_metadata(&bytes, &MetadataBlobs::default()).unwrap();
        assert_eq!(out, bytes);
        assert!(written.is_empty());
    }
}
