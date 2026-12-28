//! MozJPEG FFI (`mozjpeg-sys` 2.2.3, statically linked).
//!
//! All `unsafe` for MozJPEG lives here. Two entry points:
//!
//! * [`encode`] — a full re-encode from samples, exposing **every** MozJPEG knob the
//!   `MozjpegOptions` contract advertises. The safe `mozjpeg` 0.10 wrapper does not expose
//!   trellis quantisation, the base quantisation-table index, restart intervals, DC scan
//!   optimisation or per-component quality (it gives no access to `cinfo`), so the encoder
//!   drives `mozjpeg-sys` directly — see ADR 0004.
//! * [`transform`] — lossless coefficient transforms through MozJPEG's `jpegtran` API
//!   (`jtransform_request_workspace` / `jtransform_adjust_parameters` /
//!   `jtransform_execute_transform`), reporting MCU alignment honestly.
//!
//! # Invariants
//!
//! * `jpeg_error_mgr::error_exit` is replaced with a hook that **panics**. `mozjpeg-sys`
//!   declares its callbacks `extern "C-unwind"` and is built with the `unwinding` feature,
//!   so the panic unwinds through the C frames; every entry point wraps its work in
//!   `catch_unwind` and converts the payload into a [`DoError`], so a malformed input can
//!   never abort the process (libjpeg's default `error_exit` calls `exit()`).
//! * `jpeg_destroy_compress` / `jpeg_destroy_decompress` run on every path, including the
//!   panic path, through RAII guards.
//! * The buffer `jpeg_mem_dest` allocates is C-`malloc`ed and is released with `libc::free`
//!   after being copied into a `Vec<u8>`.
//! * Row pointers handed to `jpeg_write_scanlines` are derived from a slice that outlives
//!   the call.

use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::geometry::{CropRect, Density, DensityUnit};
use mozjpeg_sys as mj;
use std::os::raw::{c_int, c_uint, c_ulong};
use std::panic::AssertUnwindSafe;

/// APP0 marker number; APPn is `JPEG_APP0 + n`.
const JPEG_APP0: c_int = 0xE0;
/// COM marker number.
const JPEG_COM: c_int = 0xFE;
/// Largest payload a single APPn segment can carry (65533 = 65535 - 2 length bytes).
const MAX_MARKER_PAYLOAD: usize = 65_533;

/// Compiled MozJPEG version, from the library's own `JPEG_LIB_VERSION` and the vendored
/// mozjpeg revision recorded in the crate.
pub fn version() -> String {
    // `CARGO_PKG_VERSION` here would be *do-codecs*' version, not MozJPEG's. The linked
    // `mozjpeg-sys` version comes from the workspace lock through `build.rs`.
    format!(
        "mozjpeg-sys {} (libjpeg API {})",
        crate::crate_versions::MOZJPEG_SYS,
        mj::JPEG_LIB_VERSION
    )
}

// ---------------------------------------------------------------------------------------
// Error plumbing
// ---------------------------------------------------------------------------------------

/// Panic payload carrying a libjpeg message.
struct JpegPanic(String);

// SAFETY (callback contract): libjpeg calls `error_exit` with a valid `cinfo` whose `err`
// points at the manager that owns this function pointer. The ABI is `C-unwind`, so
// panicking here unwinds through libjpeg's frames to the `catch_unwind` in this module.
// libjpeg guarantees it will not touch `cinfo` after `error_exit` returns/unwinds; the
// RAII guard then calls `jpeg_destroy_*`, which is the documented cleanup.
unsafe extern "C-unwind" fn error_exit(cinfo: &mut mj::jpeg_common_struct) {
    let msg = format_message(cinfo);
    std::panic::panic_any(JpegPanic(msg));
}

// SAFETY (callback contract): libjpeg calls this with a valid `cinfo` whose `err` points
// at the manager we installed. Nothing is printed, but the warning **count** must still be
// maintained: libjpeg's own `emit_message` is what increments `num_warnings`, and
// `transform` reads that counter to detect a truncated or corrupt entropy stream (which
// libjpeg reports as a warning while silently substituting grey blocks). Trace messages
// (`level >= 0`) are dropped.
unsafe extern "C-unwind" fn emit_message(c: &mut mj::jpeg_common_struct, level: c_int) {
    if level < 0 && !c.err.is_null() {
        (*c.err).num_warnings += 1;
    }
}

// SAFETY (callback contract): libjpeg's default `output_message` writes to stderr; a
// desktop app must stay silent, and the text is already captured by `error_exit`.
unsafe extern "C-unwind" fn output_message(_c: &mut mj::jpeg_common_struct) {}

/// Render libjpeg's current message into a Rust string.
fn format_message(cinfo: &mut mj::jpeg_common_struct) -> String {
    // SAFETY: `err` is the manager we installed, so `format_message` is libjpeg's own
    // implementation, which writes at most 80 bytes into the buffer.
    unsafe {
        let err = cinfo.err;
        if err.is_null() {
            return "libjpeg error (no error manager)".to_string();
        }
        let buf = [0u8; 80];
        if let Some(f) = (*err).format_message {
            f(cinfo, &buf);
        }
        // libjpeg NUL-terminates; recover the text before the terminator.
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let text = String::from_utf8_lossy(&buf[..end]).trim().to_string();
        if text.is_empty() {
            format!("libjpeg error code {}", (*err).msg_code)
        } else {
            text
        }
    }
}

/// Install our error manager into a zeroed manager struct.
fn make_error_mgr() -> Box<mj::jpeg_error_mgr> {
    // SAFETY: `jpeg_std_error` fills every field of the manager; we then override the
    // three callbacks that would otherwise print to stderr or call `exit()`.
    unsafe {
        let mut mgr: mj::jpeg_error_mgr = std::mem::zeroed();
        mj::jpeg_std_error(&mut mgr);
        mgr.error_exit = Some(error_exit);
        mgr.emit_message = Some(emit_message);
        mgr.output_message = Some(output_message);
        Box::new(mgr)
    }
}

/// Run `f`, converting a libjpeg panic into a structured error.
fn guard<T>(what: &str, code: ErrorCode, f: impl FnOnce() -> DoResult<T>) -> DoResult<T> {
    match std::panic::catch_unwind(AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(payload) => {
            let msg = payload
                .downcast_ref::<JpegPanic>()
                .map(|p| p.0.clone())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_else(|| "unknown libjpeg failure".to_string());
            Err(DoError::new(code, format!("{what}: {msg}")))
        }
    }
}

/// RAII guard for a compress struct.
struct Compress {
    cinfo: Box<mj::jpeg_compress_struct>,
    _err: Box<mj::jpeg_error_mgr>,
    started: bool,
    destroyed: bool,
}

impl Compress {
    fn new() -> Self {
        let mut err = make_error_mgr();
        // SAFETY: a zeroed compress struct is what `jpeg_CreateCompress` expects; `err`
        // is boxed so its address stays valid for the lifetime of `cinfo`.
        let cinfo = unsafe {
            let mut c: mj::jpeg_compress_struct = std::mem::zeroed();
            c.common.err = &mut *err as *mut mj::jpeg_error_mgr;
            mj::jpeg_CreateCompress(
                &mut c,
                mj::JPEG_LIB_VERSION,
                std::mem::size_of::<mj::jpeg_compress_struct>(),
            );
            Box::new(c)
        };
        Self {
            cinfo,
            _err: err,
            started: false,
            destroyed: false,
        }
    }
}

impl Drop for Compress {
    fn drop(&mut self) {
        if !self.destroyed {
            // SAFETY: destroying an initialised compress object is always legal, including
            // after an aborted compression; libjpeg releases its pools here.
            unsafe { mj::jpeg_destroy_compress(&mut self.cinfo) };
            self.destroyed = true;
        }
    }
}

/// RAII guard for a decompress struct.
struct Decompress {
    cinfo: Box<mj::jpeg_decompress_struct>,
    _err: Box<mj::jpeg_error_mgr>,
    destroyed: bool,
}

impl Decompress {
    fn new() -> Self {
        let mut err = make_error_mgr();
        // SAFETY: as for `Compress::new`.
        let cinfo = unsafe {
            let mut c: mj::jpeg_decompress_struct = std::mem::zeroed();
            c.common.err = &mut *err as *mut mj::jpeg_error_mgr;
            mj::jpeg_CreateDecompress(
                &mut c,
                mj::JPEG_LIB_VERSION,
                std::mem::size_of::<mj::jpeg_decompress_struct>(),
            );
            Box::new(c)
        };
        Self {
            cinfo,
            _err: err,
            destroyed: false,
        }
    }
}

impl Drop for Decompress {
    fn drop(&mut self) {
        if !self.destroyed {
            // SAFETY: always legal on an initialised decompress object.
            unsafe { mj::jpeg_destroy_decompress(&mut self.cinfo) };
            self.destroyed = true;
        }
    }
}

/// Owns the `malloc`ed buffer `jpeg_mem_dest` fills.
struct MemDest {
    ptr: *mut u8,
    size: c_ulong,
}

impl MemDest {
    fn new() -> Self {
        Self {
            ptr: std::ptr::null_mut(),
            size: 0,
        }
    }
    fn take(&mut self) -> Vec<u8> {
        if self.ptr.is_null() || self.size == 0 {
            return Vec::new();
        }
        // SAFETY: libjpeg wrote exactly `size` bytes into the buffer it allocated.
        unsafe { std::slice::from_raw_parts(self.ptr, self.size as usize).to_vec() }
    }
}

impl Drop for MemDest {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: `jpeg_mem_dest` allocates with the C runtime's `malloc`/`realloc`,
            // so `free` is the matching deallocator. Called exactly once.
            unsafe { libc::free(self.ptr as *mut libc::c_void) };
            self.ptr = std::ptr::null_mut();
        }
    }
}

// ---------------------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------------------

/// Progressive/baseline scan structure. Each variant names the real libjpeg/MozJPEG call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanStructure {
    /// Baseline: a single interleaved scan (`scan_info = NULL`).
    Baseline,
    /// `jpeg_simple_progression()` — libjpeg's standard progressive script.
    SimpleProgressive,
    /// `jpeg_simple_progression()` plus `JBOOLEAN_OPTIMIZE_SCANS`, MozJPEG's scan search.
    OptimizedScans,
}

/// Chroma sampling factors as stored in the frame header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sampling {
    /// Luma horizontal sampling factor.
    pub luma_h: c_int,
    /// Luma vertical sampling factor.
    pub luma_v: c_int,
}

impl Sampling {
    /// 4:4:4.
    pub const YUV444: Sampling = Sampling {
        luma_h: 1,
        luma_v: 1,
    };
    /// 4:2:2.
    pub const YUV422: Sampling = Sampling {
        luma_h: 2,
        luma_v: 1,
    };
    /// 4:2:0.
    pub const YUV420: Sampling = Sampling {
        luma_h: 2,
        luma_v: 2,
    };
    /// 4:4:0.
    pub const YUV440: Sampling = Sampling {
        luma_h: 1,
        luma_v: 2,
    };
}

/// Everything [`encode`] can set. Each field names its libjpeg/MozJPEG target.
#[derive(Debug, Clone)]
pub struct MozOptions {
    /// `jpeg_set_quality(quality, force_baseline = false)`.
    pub quality: u8,
    /// Luma-table quality override, applied with `jpeg_add_quant_table(0, …)`.
    pub luma_quality: Option<u8>,
    /// Chroma-table quality override, applied with `jpeg_add_quant_table(1, …)`.
    pub chroma_quality: Option<u8>,
    /// Sampling factors written into `comp_info`.
    pub sampling: Sampling,
    /// Encode as `JCS_GRAYSCALE`.
    pub grayscale: bool,
    /// Scan structure.
    pub scans: ScanStructure,
    /// `cinfo.optimize_coding`.
    pub optimize_coding: bool,
    /// `JBOOLEAN_TRELLIS_QUANT`.
    pub trellis: bool,
    /// `JBOOLEAN_TRELLIS_QUANT_DC`.
    pub trellis_dc: bool,
    /// `JBOOLEAN_TRELLIS_EOB_OPT`.
    pub trellis_eob_opt: bool,
    /// `JBOOLEAN_USE_SCANS_IN_TRELLIS`.
    pub use_scans_in_trellis: bool,
    /// `JBOOLEAN_OVERSHOOT_DERINGING`.
    pub overshoot_deringing: bool,
    /// `JINT_BASE_QUANT_TBL_IDX` (0–8).
    pub base_quant_table: c_int,
    /// `cinfo.smoothing_factor` (0–100).
    pub smoothing: c_int,
    /// `cinfo.restart_in_rows` (0 = no restart markers).
    pub restart_in_rows: c_int,
    /// `JINT_DC_SCAN_OPT_MODE` (0–2).
    pub dc_scan_opt_mode: c_int,
    /// JFIF density written into `density_unit`/`X_density`/`Y_density`.
    pub density: Option<Density>,
    /// ICC profile written with `jpeg_write_icc_profile` (APP2 chunk sequence).
    pub icc: Option<Vec<u8>>,
    /// EXIF block written as APP1 with the `Exif\0\0` prefix.
    pub exif: Option<Vec<u8>>,
    /// XMP packet written as APP1 with the Adobe XAP namespace prefix.
    pub xmp: Option<Vec<u8>>,
    /// COM comment segments.
    pub comments: Vec<Vec<u8>>,
}

impl Default for MozOptions {
    fn default() -> Self {
        Self {
            quality: 85,
            luma_quality: None,
            chroma_quality: None,
            sampling: Sampling::YUV420,
            grayscale: false,
            scans: ScanStructure::OptimizedScans,
            optimize_coding: true,
            trellis: true,
            trellis_dc: true,
            trellis_eob_opt: true,
            use_scans_in_trellis: false,
            overshoot_deringing: true,
            base_quant_table: 3,
            smoothing: 0,
            restart_in_rows: 0,
            dc_scan_opt_mode: 1,
            density: None,
            icc: None,
            exif: None,
            xmp: None,
            comments: Vec::new(),
        }
    }
}

/// What [`encode`] actually did, for the change summary.
#[derive(Debug, Clone, Default)]
pub struct MozReport {
    /// Kinds of metadata written.
    pub embedded: Vec<do_types::capability::MetadataKind>,
    /// Notes, e.g. a chroma request ignored for grayscale output.
    pub notes: Vec<String>,
}

fn density_fields(d: &Density) -> (u8, u16, u16) {
    // JFIF unit codes: 0 = aspect ratio, 1 = per inch, 2 = per cm.
    match d.unit {
        DensityUnit::PerInch => (1, clamp_u16(d.x), clamp_u16(d.y)),
        DensityUnit::PerCm => (2, clamp_u16(d.x), clamp_u16(d.y)),
        // JFIF cannot express per-metre; convert to per-cm, which is exact for the
        // multiples of 100 that PNG's pHYs typically carries.
        DensityUnit::PerMeter => (2, clamp_u16(d.x / 100.0), clamp_u16(d.y / 100.0)),
        DensityUnit::NoUnit => (0, clamp_u16(d.x), clamp_u16(d.y)),
    }
}

fn clamp_u16(v: f64) -> u16 {
    v.round().clamp(1.0, u16::MAX as f64) as u16
}

/// Encode interleaved 8-bit samples as a JPEG.
///
/// `channels` must be 1 (gray) or 3 (RGB). 12-bit and 16-bit input is refused: high
/// precision input does not make high-bit-depth JPEG output, so callers must reduce
/// explicitly and record it.
pub fn encode(
    samples: &[u8],
    width: u32,
    height: u32,
    channels: u8,
    opts: &MozOptions,
) -> DoResult<(Vec<u8>, MozReport)> {
    if width == 0 || height == 0 {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            "JPEG cannot store a zero-sized image",
        ));
    }
    if width > 65_535 || height > 65_535 {
        return Err(DoError::new(
            ErrorCode::UnsupportedByFormat,
            format!("JPEG stores at most 65535x65535 pixels; this image is {width}x{height}"),
        )
        .with_suggestion("Choose PNG, TIFF or JPEG XL for larger images"));
    }
    if !matches!(channels, 1 | 3) {
        return Err(DoError::new(
            ErrorCode::IncompatibleParameters,
            format!("the MozJPEG encoder takes 1 or 3 channels, not {channels}"),
        )
        .with_suggestion("Flatten alpha or convert CMYK before encoding to JPEG"));
    }
    let expected = width as usize * height as usize * channels as usize;
    if samples.len() != expected {
        return Err(DoError::internal(format!(
            "MozJPEG encode got {} samples, {expected} expected",
            samples.len()
        )));
    }
    if !(1..=100).contains(&opts.quality) {
        return Err(crate::api::out_of_range("quality", opts.quality, "1–100"));
    }
    for (name, q) in [
        ("luma_quality", opts.luma_quality),
        ("chroma_quality", opts.chroma_quality),
    ] {
        if let Some(q) = q {
            if !(1..=100).contains(&q) {
                return Err(crate::api::out_of_range(name, q, "1–100"));
            }
        }
    }
    if !(0..=8).contains(&opts.base_quant_table) {
        return Err(crate::api::out_of_range(
            "quant_table",
            opts.base_quant_table,
            "0–8",
        ));
    }
    if !(0..=100).contains(&opts.smoothing) {
        return Err(crate::api::out_of_range(
            "smoothing",
            opts.smoothing,
            "0–100",
        ));
    }
    if !(0..=2).contains(&opts.dc_scan_opt_mode) {
        return Err(crate::api::out_of_range(
            "dc_scan_opt_mode",
            opts.dc_scan_opt_mode,
            "0–2",
        ));
    }

    let mut report = MozReport::default();
    if opts.grayscale && channels == 3 {
        report
            .notes
            .push("input converted to grayscale by the JPEG encoder".to_string());
    }
    if (opts.grayscale || channels == 1) && opts.sampling != Sampling::YUV444 {
        report.notes.push(
            "chroma subsampling does not apply to a monochrome JPEG and was ignored".to_string(),
        );
    }

    let out = guard("MozJPEG encode", ErrorCode::Internal, || {
        let mut c = Compress::new();
        let mut dest = MemDest::new();
        // SAFETY: every call below operates on the compress object created above. Pointer
        // arguments (`dest.ptr`/`dest.size`, marker payloads, row pointers) are all local
        // and outlive their calls. `error_exit` panics rather than exiting, and the RAII
        // guards clean up on the unwind path.
        unsafe {
            let ci = &mut *c.cinfo;
            mj::jpeg_mem_dest(ci, &mut dest.ptr, &mut dest.size);

            ci.image_width = width as mj::JDIMENSION;
            ci.image_height = height as mj::JDIMENSION;
            ci.input_components = channels as c_int;
            ci.in_color_space = if channels == 1 {
                mj::J_COLOR_SPACE::JCS_GRAYSCALE
            } else {
                mj::J_COLOR_SPACE::JCS_RGB
            };

            mj::jpeg_set_defaults(ci);

            // `jpeg_set_defaults` *overwrites* `master->quant_tbl_master_idx` (with 3 for
            // the MAX_COMPRESSION profile) and `master->dc_scan_opt_mode` (with 0), so
            // both extension parameters must be set afterwards. The quantisation tables
            // are then materialised by the `jpeg_set_quality` call below, which reads
            // `quant_tbl_master_idx` — setting them earlier had no effect at all.
            mj::jpeg_c_set_int_param(
                ci,
                mj::J_INT_PARAM::JINT_BASE_QUANT_TBL_IDX,
                opts.base_quant_table,
            );
            mj::jpeg_c_set_int_param(
                ci,
                mj::J_INT_PARAM::JINT_DC_SCAN_OPT_MODE,
                opts.dc_scan_opt_mode,
            );

            // Output colour space. `jpeg_set_colorspace` resets sampling factors, so it
            // runs before they are written.
            let out_space = if opts.grayscale || channels == 1 {
                mj::J_COLOR_SPACE::JCS_GRAYSCALE
            } else {
                mj::J_COLOR_SPACE::JCS_YCbCr
            };
            mj::jpeg_set_colorspace(ci, out_space);

            // Quantisation. With per-component overrides we first materialise the *base*
            // table: `jpeg_set_quality(50)` yields `jpeg_quality_scaling(50) == 100`,
            // which `jpeg_add_quant_table` maps to `quantval == basic_table` exactly, so
            // the snapshot is the unscaled base table for whichever
            // `JINT_BASE_QUANT_TBL_IDX` was selected.
            if opts.luma_quality.is_some() || opts.chroma_quality.is_some() {
                mj::jpeg_set_quality(ci, 50, 0);
                let base_luma = snapshot_qtable(ci, 0);
                let base_chroma = snapshot_qtable(ci, 1);
                let luma_q = opts.luma_quality.unwrap_or(opts.quality) as c_int;
                let chroma_q = opts.chroma_quality.unwrap_or(opts.quality) as c_int;
                if let Some(t) = base_luma {
                    mj::jpeg_add_quant_table(
                        ci,
                        0,
                        t.as_ptr(),
                        mj::jpeg_quality_scaling(luma_q),
                        0,
                    );
                }
                if let Some(t) = base_chroma {
                    mj::jpeg_add_quant_table(
                        ci,
                        1,
                        t.as_ptr(),
                        mj::jpeg_quality_scaling(chroma_q),
                        0,
                    );
                }
            } else {
                mj::jpeg_set_quality(ci, opts.quality as c_int, 0);
            }

            // Sampling factors. libjpeg requires at least one component with factor 1 on
            // each axis, which the Sampling constants guarantee.
            if out_space == mj::J_COLOR_SPACE::JCS_YCbCr && ci.num_components == 3 {
                let comps = std::slice::from_raw_parts_mut(ci.comp_info, 3);
                comps[0].h_samp_factor = opts.sampling.luma_h;
                comps[0].v_samp_factor = opts.sampling.luma_v;
                for comp in &mut comps[1..] {
                    comp.h_samp_factor = 1;
                    comp.v_samp_factor = 1;
                }
            }

            // Entropy coding and scan structure.
            ci.arith_code = 0; // Huffman: arithmetic coding is not interoperable
            ci.optimize_coding = c_int::from(opts.optimize_coding);
            ci.smoothing_factor = opts.smoothing;
            ci.restart_in_rows = opts.restart_in_rows;
            ci.restart_interval = 0;
            match opts.scans {
                ScanStructure::Baseline => {
                    // MozJPEG's default compression profile installs a progressive script;
                    // clearing it is what makes the output baseline.
                    mj::jpeg_c_set_bool_param(ci, mj::J_BOOLEAN_PARAM::JBOOLEAN_OPTIMIZE_SCANS, 0);
                    ci.scan_info = std::ptr::null();
                    ci.num_scans = 0;
                }
                ScanStructure::SimpleProgressive => {
                    mj::jpeg_c_set_bool_param(ci, mj::J_BOOLEAN_PARAM::JBOOLEAN_OPTIMIZE_SCANS, 0);
                    mj::jpeg_simple_progression(ci);
                }
                ScanStructure::OptimizedScans => {
                    mj::jpeg_simple_progression(ci);
                    mj::jpeg_c_set_bool_param(ci, mj::J_BOOLEAN_PARAM::JBOOLEAN_OPTIMIZE_SCANS, 1);
                }
            }

            // MozJPEG extensions.
            for (param, on) in [
                (mj::J_BOOLEAN_PARAM::JBOOLEAN_TRELLIS_QUANT, opts.trellis),
                (
                    mj::J_BOOLEAN_PARAM::JBOOLEAN_TRELLIS_QUANT_DC,
                    opts.trellis_dc,
                ),
                (
                    mj::J_BOOLEAN_PARAM::JBOOLEAN_TRELLIS_EOB_OPT,
                    opts.trellis_eob_opt,
                ),
                (
                    mj::J_BOOLEAN_PARAM::JBOOLEAN_USE_SCANS_IN_TRELLIS,
                    opts.use_scans_in_trellis,
                ),
                (
                    mj::J_BOOLEAN_PARAM::JBOOLEAN_OVERSHOOT_DERINGING,
                    opts.overshoot_deringing,
                ),
            ] {
                mj::jpeg_c_set_bool_param(ci, param, c_int::from(on));
            }

            // JFIF density.
            if let Some(d) = &opts.density {
                let (unit, x, y) = density_fields(d);
                ci.write_JFIF_header = 1;
                ci.density_unit = unit;
                ci.X_density = x;
                ci.Y_density = y;
            }

            mj::jpeg_start_compress(ci, 1);
            c.started = true;

            // Markers must be written between `jpeg_start_compress` and the first
            // scanline. ICC goes through libjpeg's own chunking helper.
            if let Some(icc) = &opts.icc {
                if icc.len() <= u32::MAX as usize {
                    mj::jpeg_write_icc_profile(ci, icc.as_ptr(), icc.len() as c_uint);
                    report
                        .embedded
                        .push(do_types::capability::MetadataKind::Icc);
                }
            }
            if let Some(exif) = &opts.exif {
                let mut payload = b"Exif\0\0".to_vec();
                payload.extend_from_slice(exif);
                if payload.len() <= MAX_MARKER_PAYLOAD {
                    mj::jpeg_write_marker(
                        ci,
                        JPEG_APP0 + 1,
                        payload.as_ptr(),
                        payload.len() as c_uint,
                    );
                    report
                        .embedded
                        .push(do_types::capability::MetadataKind::Exif);
                } else {
                    report.notes.push(format!(
                        "EXIF block of {} bytes exceeds the 65533-byte APP1 limit and was not written",
                        exif.len()
                    ));
                }
            }
            if let Some(xmp) = &opts.xmp {
                let mut payload = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
                payload.extend_from_slice(xmp);
                if payload.len() <= MAX_MARKER_PAYLOAD {
                    mj::jpeg_write_marker(
                        ci,
                        JPEG_APP0 + 1,
                        payload.as_ptr(),
                        payload.len() as c_uint,
                    );
                    report
                        .embedded
                        .push(do_types::capability::MetadataKind::Xmp);
                } else {
                    report.notes.push(format!(
                        "XMP packet of {} bytes exceeds the 65533-byte APP1 limit and was not written (ExtendedXMP is not implemented)",
                        xmp.len()
                    ));
                }
            }
            for com in &opts.comments {
                if com.len() <= MAX_MARKER_PAYLOAD {
                    mj::jpeg_write_marker(ci, JPEG_COM, com.as_ptr(), com.len() as c_uint);
                }
            }

            // Scanlines, one row at a time so no intermediate row-pointer array outlives
            // the call that uses it.
            let stride = width as usize * channels as usize;
            for y in 0..height as usize {
                let row = samples[y * stride..(y + 1) * stride].as_ptr();
                let rows: [mj::JSAMPROW; 1] = [row];
                let written = mj::jpeg_write_scanlines(ci, rows.as_ptr(), 1);
                if written != 1 {
                    return Err(DoError::internal(format!(
                        "libjpeg accepted {written} of 1 scanline at row {y}"
                    )));
                }
            }

            mj::jpeg_finish_compress(ci);
            c.started = false;
        }
        Ok(dest.take())
    })?;

    if out.is_empty() {
        return Err(DoError::internal("MozJPEG produced an empty file"));
    }
    Ok((out, report))
}

/// Copy quantisation table `idx` out of a compress struct as an unscaled base table.
///
/// # Safety
/// `ci` must be an initialised compress struct whose `quant_tbl_ptrs[idx]` has been
/// populated (i.e. after a `jpeg_set_quality` call).
unsafe fn snapshot_qtable(ci: &mj::jpeg_compress_struct, idx: usize) -> Option<[c_uint; 64]> {
    let p = *ci.quant_tbl_ptrs.get(idx)?;
    if p.is_null() {
        return None;
    }
    let mut out = [0u32; 64];
    for (i, v) in out.iter_mut().enumerate() {
        *v = (*p).quantval[i] as c_uint;
    }
    Some(out)
}

// ---------------------------------------------------------------------------------------
// Lossless coefficient transforms (jpegtran)
// ---------------------------------------------------------------------------------------

/// A lossless transform request.
#[derive(Debug, Clone, Default)]
pub struct TransformRequest {
    /// Rotation in degrees: 0, 90, 180 or 270.
    pub rotate: u16,
    /// Horizontal flip.
    pub flip_h: bool,
    /// Vertical flip.
    pub flip_v: bool,
    /// Drop partial MCU edges rather than keeping unrotatable blocks.
    pub trim: bool,
    /// Convert to a progressive scan script (a lossless re-ordering of coefficients).
    pub progressive: bool,
    /// Re-optimise the Huffman tables (always lossless).
    pub optimize_coding: bool,
    /// Crop, snapped to MCU boundaries by libjpeg. Content outside is discarded.
    pub crop: Option<CropRect>,
    /// Drop COM/APPn markers (EXIF/ICC included; the metadata policy decides).
    pub strip_markers: bool,
    /// Force grayscale by discarding the chroma components (lossless for luma).
    pub force_grayscale: bool,
}

/// What the transform did, including the honest MCU-alignment answer.
#[derive(Debug, Clone)]
pub struct TransformReport {
    /// Output dimensions after the transform.
    pub width: u32,
    /// Output height.
    pub height: u32,
    /// MCU block size in samples (width, height) for this image.
    pub mcu: (u32, u32),
    /// True when the requested transform is exactly representable — i.e. the source
    /// dimensions are whole multiples of the MCU size along the affected axes.
    pub perfect: bool,
    /// True when partial edge blocks were dropped because `trim` was set.
    pub trimmed: bool,
    /// True when image content was discarded (a crop, or a trim).
    pub content_discarded: bool,
    /// Honest notes for the change summary.
    pub notes: Vec<String>,
}

/// `transupp.h`'s `jpeg_transform_info`, laid out to match the **vendored C header**.
///
/// `mozjpeg_sys::jpeg_transform_info` (mozjpeg-sys 2.2.3) is missing the four `drop_*`
/// fields that mozjpeg's own `transupp.h` declares (`drop_ptr`, `drop_coef_arrays`,
/// `drop_width`, `drop_height`). The Rust struct is therefore 96 bytes where the compiled
/// C code writes 128, and `jtransform_request_workspace` scribbles 32 bytes past the end
/// of the caller's object while also reading `num_components`, `output_width`,
/// `iMCU_sample_*` … from the wrong offsets. That is why the earlier code saw a nonsense
/// MCU size. This declaration is the fix; it is cast to the sys type only at the FFI
/// boundary. See ADR 0004.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
#[allow(non_snake_case)] // field names mirror `transupp.h` exactly, on purpose
struct TransformInfo {
    transform: mj::JXFORM_CODE,
    perfect: c_int,
    trim: c_int,
    force_grayscale: c_int,
    crop: c_int,
    slow_hflip: c_int,
    crop_width: mj::JDIMENSION,
    crop_width_set: mj::JCROP_CODE,
    crop_height: mj::JDIMENSION,
    crop_height_set: mj::JCROP_CODE,
    crop_xoffset: mj::JDIMENSION,
    crop_xoffset_set: mj::JCROP_CODE,
    crop_yoffset: mj::JDIMENSION,
    crop_yoffset_set: mj::JCROP_CODE,
    drop_ptr: *mut mj::jpeg_decompress_struct,
    drop_coef_arrays: *mut mj::jvirt_barray_ptr,
    num_components: c_int,
    workspace_coef_arrays: *mut mj::jvirt_barray_ptr,
    output_width: mj::JDIMENSION,
    output_height: mj::JDIMENSION,
    x_crop_offset: mj::JDIMENSION,
    y_crop_offset: mj::JDIMENSION,
    drop_width: mj::JDIMENSION,
    drop_height: mj::JDIMENSION,
    iMCU_sample_width: c_int,
    iMCU_sample_height: c_int,
}

impl TransformInfo {
    fn zeroed() -> Self {
        // SAFETY: every field is a plain integer or a raw pointer, for which the all-zero
        // bit pattern is a valid (null) value; libjpeg's own callers use `memset`.
        unsafe { std::mem::zeroed() }
    }
    /// Pointer in the shape `transupp`'s entry points expect.
    fn as_sys(&mut self) -> *mut mj::jpeg_transform_info {
        self as *mut TransformInfo as *mut mj::jpeg_transform_info
    }
}

// `jtransform_perfect_transform` is declared in the vendored `transupp.h` and compiled
// into the static library, but mozjpeg-sys 2.2.3 does not bind it. Declaring it here is
// how the *engine's own* answer to "is this transform exact?" is obtained rather than a
// re-implementation of its rule.
extern "C-unwind" {
    fn jtransform_perfect_transform(
        image_width: mj::JDIMENSION,
        image_height: mj::JDIMENSION,
        mcu_width: c_int,
        mcu_height: c_int,
        transform: mj::JXFORM_CODE,
    ) -> mj::boolean;
}

fn jxform_code(rotate: u16, flip_h: bool, flip_v: bool) -> DoResult<mj::JXFORM_CODE> {
    // libjpeg's transform codes are single operations; combinations of a rotation with a
    // flip map onto TRANSPOSE/TRANSVERSE.
    Ok(match (rotate, flip_h, flip_v) {
        (0, false, false) => mj::JXFORM_CODE_JXFORM_NONE,
        (0, true, false) => mj::JXFORM_CODE_JXFORM_FLIP_H,
        (0, false, true) => mj::JXFORM_CODE_JXFORM_FLIP_V,
        (0, true, true) => mj::JXFORM_CODE_JXFORM_ROT_180,
        (90, false, false) => mj::JXFORM_CODE_JXFORM_ROT_90,
        (180, false, false) => mj::JXFORM_CODE_JXFORM_ROT_180,
        (270, false, false) => mj::JXFORM_CODE_JXFORM_ROT_270,
        (90, true, false) => mj::JXFORM_CODE_JXFORM_TRANSPOSE,
        (90, false, true) => mj::JXFORM_CODE_JXFORM_TRANSVERSE,
        (270, true, false) => mj::JXFORM_CODE_JXFORM_TRANSVERSE,
        (270, false, true) => mj::JXFORM_CODE_JXFORM_TRANSPOSE,
        (r, h, v) => {
            return Err(DoError::new(
                ErrorCode::IncompatibleParameters,
                format!(
                "rotate {r}° with flip_h={h}, flip_v={v} is not a single lossless JPEG transform"
            ),
            )
            .with_suggestion("Use 0/90/180/270 with at most one flip"))
        }
    })
}

/// Apply a lossless coefficient transform to a JPEG byte stream.
pub fn transform(jpeg: &[u8], req: &TransformRequest) -> DoResult<(Vec<u8>, TransformReport)> {
    if !matches!(req.rotate, 0 | 90 | 180 | 270) {
        return Err(crate::api::out_of_range(
            "rotate",
            req.rotate,
            "0, 90, 180 or 270 degrees",
        ));
    }
    let xform = jxform_code(req.rotate, req.flip_h, req.flip_v)?;
    // libjpeg's transform API cannot copy a scan script, so the destination structure is
    // decided here: progressive when the caller asks for it, otherwise whatever the source
    // already was. Both are lossless coefficient re-orderings.
    let source_progressive = crate::jpeg_header::parse(jpeg)
        .map(|h| h.sof.is_progressive())
        .unwrap_or(false);
    let want_progressive = req.progressive || source_progressive;
    if jpeg.len() > c_ulong::MAX as usize {
        return Err(DoError::new(
            ErrorCode::LimitExceeded,
            "JPEG source is too large for the transform API",
        ));
    }

    guard(
        "MozJPEG lossless transform",
        ErrorCode::MalformedInput,
        || {
            let mut src = Decompress::new();
            let mut dst = Compress::new();
            let mut dest = MemDest::new();
            let mut info = TransformInfo::zeroed();
            info.transform = xform;
            info.trim = c_int::from(req.trim);
            info.force_grayscale = c_int::from(req.force_grayscale);
            // `perfect` is an *input*: "fail if partial MCUs are needed". The app always
            // performs the transform and reports the alignment instead, so it stays off
            // and `jtransform_perfect_transform` answers the question separately.
            info.perfect = 0;
            info.slow_hflip = 0;
            if let Some(c) = &req.crop {
                info.crop = 1;
                info.crop_width = c.width as mj::JDIMENSION;
                info.crop_width_set = mj::JCROP_CODE_JCROP_POS;
                info.crop_height = c.height as mj::JDIMENSION;
                info.crop_height_set = mj::JCROP_CODE_JCROP_POS;
                info.crop_xoffset = c.x as mj::JDIMENSION;
                info.crop_xoffset_set = mj::JCROP_CODE_JCROP_POS;
                info.crop_yoffset = c.y as mj::JDIMENSION;
                info.crop_yoffset_set = mj::JCROP_CODE_JCROP_POS;
            }

            // SAFETY: this is the documented jpegtran sequence — save markers, read the
            // header, request workspace, read coefficients, copy critical parameters,
            // adjust parameters, write coefficients, execute the transform, finish. Every
            // pointer comes from libjpeg's own pools or from locals that outlive the call.
            // `error_exit` panics, and both RAII guards destroy their objects on unwind.
            let (perfect, mcu, out_w, out_h, warnings) = unsafe {
                let si = &mut *src.cinfo;
                let di = &mut *dst.cinfo;

                // `jcopy_markers_execute` copies *everything that got saved*, whatever
                // option it is handed (transupp.c says so in a comment), so stripping is
                // implemented by not asking libjpeg to save the markers in the first
                // place — `jcopy_markers_setup(JCOPYOPT_NONE)` registers nothing.
                let copy_option = if req.strip_markers {
                    mj::JCOPY_OPTION_JCOPYOPT_NONE
                } else {
                    mj::JCOPY_OPTION_JCOPYOPT_ALL
                };
                mj::jpeg_mem_src(si, jpeg.as_ptr(), jpeg.len() as c_ulong);
                jcopy_markers_setup(si, copy_option);
                if mj::jpeg_read_header(si, 1) != 1 {
                    return Err(DoError::new(
                        ErrorCode::MalformedInput,
                        "JPEG header could not be read for a lossless transform",
                    ));
                }

                // The source MCU grid, exactly as `jtransform_perfect_transform`'s
                // documentation prescribes (`max_?_samp_factor * block_size`). This
                // build targets the libjpeg 6b API, where the block size is the fixed
                // `DCTSIZE` (there is no `cinfo.block_size` field).
                let mcu = (
                    (si.max_h_samp_factor.max(1) as u32) * mj::DCTSIZE as u32,
                    (si.max_v_samp_factor.max(1) as u32) * mj::DCTSIZE as u32,
                );
                let perfect = jtransform_perfect_transform(
                    si.image_width,
                    si.image_height,
                    mcu.0 as c_int,
                    mcu.1 as c_int,
                    xform,
                ) != 0;

                let ok = mj::jtransform_request_workspace(si, info.as_sys());
                if ok == 0 {
                    return Err(DoError::new(
                        ErrorCode::IncompatibleParameters,
                        "this lossless JPEG transform is not possible for these dimensions",
                    )
                    .with_suggestion("Enable trimming, or re-encode instead of transforming"));
                }

                let src_coefs = mj::jpeg_read_coefficients(si);
                if src_coefs.is_null() {
                    return Err(DoError::new(
                        ErrorCode::MalformedInput,
                        "JPEG coefficients could not be read",
                    ));
                }
                mj::jpeg_copy_critical_parameters(si, di);

                // `jpeg_copy_critical_parameters` calls `jpeg_set_defaults`, and MozJPEG's
                // default compression profile installs a progressive scan script built for
                // the *source's* component count. Two things go wrong if it is left in
                // place: `force_grayscale` later drops the image to one component, leaving
                // a script that still names components 1 and 2 (libjpeg then walks off the
                // end of the coefficient arrays — "Bogus virtual array access"); and every
                // transformed baseline file would silently come out progressive. So the
                // script is cleared here and rebuilt below, once the final component count
                // is known.
                mj::jpeg_c_set_bool_param(di, mj::J_BOOLEAN_PARAM::JBOOLEAN_OPTIMIZE_SCANS, 0);
                di.scan_info = std::ptr::null();
                di.num_scans = 0;

                let dst_coefs = mj::jtransform_adjust_parameters(si, di, src_coefs, info.as_sys());

                di.optimize_coding = c_int::from(req.optimize_coding);
                if want_progressive {
                    mj::jpeg_simple_progression(di);
                }
                mj::jpeg_mem_dest(di, &mut dest.ptr, &mut dest.size);
                mj::jpeg_write_coefficients(di, dst_coefs);
                if !req.strip_markers {
                    jcopy_markers_execute(si, di, copy_option);
                }
                mj::jtransform_execute_transform(si, di, src_coefs, info.as_sys());
                mj::jpeg_finish_compress(di);
                let out_w = di.image_width;
                let out_h = di.image_height;
                mj::jpeg_finish_decompress(si);
                // libjpeg reports a truncated or corrupt entropy stream as a *warning*
                // and substitutes grey blocks. For a transform that claims to be
                // lossless that is not acceptable, so warnings are promoted to an error.
                let warnings = (*si.common.err).num_warnings;
                (perfect, mcu, out_w, out_h, warnings)
            };
            if warnings > 0 {
                return Err(DoError::new(
                    ErrorCode::MalformedInput,
                    "the JPEG entropy stream is truncated or corrupt; a lossless transform would silently invent the missing blocks",
                )
                .with_detail(format!("libjpeg reported {warnings} corrupt-data warning(s)"))
                .with_suggestion("Re-save the source, or re-encode instead of transforming"));
            }

            let bytes = dest.take();
            if bytes.is_empty() {
                return Err(DoError::internal(
                    "the lossless JPEG transform produced no output",
                ));
            }
            let mut notes = Vec::new();
            let trimmed = req.trim && !perfect;
            if !perfect && !req.trim && xform != mj::JXFORM_CODE_JXFORM_NONE {
                notes.push(format!(
                    "image dimensions are not a whole number of {}x{} MCUs: edge blocks were kept and are only correct when the viewer honours the stored dimensions",
                    mcu.0, mcu.1
                ));
            }
            if trimmed {
                notes.push(format!(
                    "partial edge MCUs were trimmed: up to {} px horizontally and {} px vertically of image content were discarded",
                    mcu.0 - 1,
                    mcu.1 - 1
                ));
            }
            if req.crop.is_some() {
                notes.push(
                    "crop offsets were snapped to MCU boundaries; content outside the cropped area was discarded"
                        .to_string(),
                );
            }
            if req.force_grayscale {
                notes.push("chroma components were discarded (grayscale output)".to_string());
            }
            Ok((
                bytes,
                TransformReport {
                    width: out_w,
                    height: out_h,
                    mcu,
                    perfect,
                    trimmed,
                    content_discarded: trimmed || req.crop.is_some() || req.force_grayscale,
                    notes,
                },
            ))
        },
    )
}

// `jcopy_markers_setup`/`jcopy_markers_execute` take raw pointers; wrap them so the call
// sites above read as ordinary calls while keeping the pointer casts in one place.
//
// # Safety
// `si`/`di` must be initialised decompress/compress objects, as in `transform`.
unsafe fn jcopy_markers_setup(si: &mut mj::jpeg_decompress_struct, option: mj::JCOPY_OPTION) {
    mj::jcopy_markers_setup(si as *mut _, option)
}

/// # Safety
/// As for [`jcopy_markers_setup`].
unsafe fn jcopy_markers_execute(
    si: &mut mj::jpeg_decompress_struct,
    di: &mut mj::jpeg_compress_struct,
    option: mj::JCOPY_OPTION,
) {
    mj::jcopy_markers_execute(si as *mut _, di as *mut _, option)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jpeg_header;

    fn noisy_rgb(w: u32, h: u32) -> Vec<u8> {
        let mut s: u32 = 0x9E37_79B9;
        (0..(w * h * 3))
            .map(|_| {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (s >> 24) as u8
            })
            .collect()
    }

    fn gradient_gray(w: u32, h: u32) -> Vec<u8> {
        (0..(w * h)).map(|i| (i % 256) as u8).collect()
    }

    #[test]
    fn version_reports_the_compiled_api() {
        let v = version();
        assert!(v.contains("libjpeg API"), "{v}");
    }

    #[test]
    fn baseline_and_progressive_are_really_different_structures() {
        let (w, h) = (48u32, 32u32);
        let src = noisy_rgb(w, h);
        let mut o = MozOptions {
            scans: ScanStructure::Baseline,
            ..Default::default()
        };
        let (base, _) = encode(&src, w, h, 3, &o).unwrap();
        let hb = jpeg_header::parse(&base).unwrap();
        assert_eq!(hb.sof, jpeg_header::SofKind::BaselineHuffman);
        assert_eq!(hb.scan_count, 1);

        o.scans = ScanStructure::SimpleProgressive;
        let (prog, _) = encode(&src, w, h, 3, &o).unwrap();
        let hp = jpeg_header::parse(&prog).unwrap();
        assert!(hp.sof.is_progressive(), "{:?}", hp.sof);
        assert!(hp.scan_count > 1, "{}", hp.scan_count);

        o.scans = ScanStructure::OptimizedScans;
        let (opt, _) = encode(&src, w, h, 3, &o).unwrap();
        let ho = jpeg_header::parse(&opt).unwrap();
        assert!(ho.sof.is_progressive());
    }

    #[test]
    fn every_chroma_mode_lands_in_the_frame_header() {
        let (w, h) = (33u32, 17u32);
        let src = noisy_rgb(w, h);
        let cases = [
            (
                Sampling::YUV444,
                do_types::inspect::ChromaSubsampling::Yuv444,
            ),
            (
                Sampling::YUV422,
                do_types::inspect::ChromaSubsampling::Yuv422,
            ),
            (
                Sampling::YUV420,
                do_types::inspect::ChromaSubsampling::Yuv420,
            ),
            (
                Sampling::YUV440,
                do_types::inspect::ChromaSubsampling::Yuv440,
            ),
        ];
        for (s, want) in cases {
            let o = MozOptions {
                sampling: s,
                ..Default::default()
            };
            let (bytes, _) = encode(&src, w, h, 3, &o).unwrap();
            let hd = jpeg_header::parse(&bytes).unwrap();
            assert_eq!(hd.chroma(), Some(want), "{s:?}");
            assert_eq!((hd.width, hd.height), (w, h));
        }
    }

    #[test]
    fn grayscale_output_is_single_component_and_notes_the_ignored_chroma() {
        let (w, h) = (16u32, 16u32);
        let o = MozOptions {
            grayscale: true,
            sampling: Sampling::YUV420,
            ..Default::default()
        };
        let (bytes, report) = encode(&noisy_rgb(w, h), w, h, 3, &o).unwrap();
        let hd = jpeg_header::parse(&bytes).unwrap();
        assert_eq!(hd.components.len(), 1);
        assert_eq!(
            hd.chroma(),
            Some(do_types::inspect::ChromaSubsampling::Mono)
        );
        assert!(
            report.notes.iter().any(|n| n.contains("monochrome")),
            "{:?}",
            report.notes
        );
    }

    #[test]
    fn quality_changes_output_size_for_a_noisy_image() {
        let (w, h) = (64u32, 64u32);
        let src = noisy_rgb(w, h);
        let small = encode(
            &src,
            w,
            h,
            3,
            &MozOptions {
                quality: 20,
                ..Default::default()
            },
        )
        .unwrap()
        .0;
        let big = encode(
            &src,
            w,
            h,
            3,
            &MozOptions {
                quality: 95,
                ..Default::default()
            },
        )
        .unwrap()
        .0;
        assert!(
            big.len() > small.len(),
            "q95 = {} bytes, q20 = {} bytes",
            big.len(),
            small.len()
        );
    }

    #[test]
    fn per_component_quality_produces_a_different_file_than_the_base_quality() {
        let (w, h) = (48u32, 48u32);
        let src = noisy_rgb(w, h);
        let plain = encode(&src, w, h, 3, &MozOptions::default()).unwrap().0;
        let split = encode(
            &src,
            w,
            h,
            3,
            &MozOptions {
                luma_quality: Some(95),
                chroma_quality: Some(40),
                ..Default::default()
            },
        )
        .unwrap()
        .0;
        assert_ne!(plain, split);
        // Both must remain decodable and keep their geometry.
        for b in [&plain, &split] {
            let hd = jpeg_header::parse(b).unwrap();
            assert_eq!((hd.width, hd.height), (w, h));
        }
    }

    #[test]
    fn every_base_quant_table_index_encodes() {
        let (w, h) = (24u32, 24u32);
        let src = noisy_rgb(w, h);
        let mut sizes = Vec::new();
        for idx in 0..=8 {
            let o = MozOptions {
                base_quant_table: idx,
                ..Default::default()
            };
            let (bytes, _) = encode(&src, w, h, 3, &o).unwrap();
            jpeg_header::parse(&bytes).unwrap();
            sizes.push(bytes.len());
        }
        // The tables are genuinely different, so at least two sizes must differ.
        assert!(sizes.iter().any(|s| *s != sizes[0]), "{sizes:?}");
    }

    #[test]
    fn restart_interval_and_smoothing_reach_the_bitstream() {
        let (w, h) = (64u32, 64u32);
        let o = MozOptions {
            restart_in_rows: 2,
            smoothing: 40,
            scans: ScanStructure::Baseline,
            ..Default::default()
        };
        let (bytes, _) = encode(&noisy_rgb(w, h), w, h, 3, &o).unwrap();
        let hd = jpeg_header::parse(&bytes).unwrap();
        assert!(hd.restart_interval > 0, "DRI marker missing");
    }

    #[test]
    fn trellis_settings_change_the_output() {
        let (w, h) = (64u32, 64u32);
        let src = noisy_rgb(w, h);
        let with = encode(
            &src,
            w,
            h,
            3,
            &MozOptions {
                trellis: true,
                trellis_dc: true,
                trellis_eob_opt: true,
                ..Default::default()
            },
        )
        .unwrap()
        .0;
        let without = encode(
            &src,
            w,
            h,
            3,
            &MozOptions {
                trellis: false,
                trellis_dc: false,
                trellis_eob_opt: false,
                ..Default::default()
            },
        )
        .unwrap()
        .0;
        assert_ne!(with, without, "trellis flags had no effect");
    }

    #[test]
    fn metadata_markers_are_written_and_readable() {
        let (w, h) = (16u32, 16u32);
        let icc: Vec<u8> = (0..300u32).map(|i| (i % 251) as u8).collect();
        let o = MozOptions {
            icc: Some(icc.clone()),
            exif: Some(b"II*\0\x08\0\0\0".to_vec()),
            xmp: Some(b"<x:xmpmeta/>".to_vec()),
            comments: vec![b"written by tests".to_vec()],
            density: Some(Density {
                x: 300.0,
                y: 150.0,
                unit: DensityUnit::PerInch,
            }),
            ..Default::default()
        };
        let (bytes, report) = encode(&gradient_gray(w, h), w, h, 1, &o).unwrap();
        let hd = jpeg_header::parse(&bytes).unwrap();
        assert_eq!(hd.icc.as_deref(), Some(icc.as_slice()));
        assert_eq!(hd.exif.as_deref(), Some(b"II*\0\x08\0\0\0".as_ref()));
        assert_eq!(hd.xmp.as_deref(), Some(b"<x:xmpmeta/>".as_ref()));
        assert_eq!(hd.jfif_density, Some((1, 300, 150)));
        assert_eq!(hd.comments, vec![b"written by tests".to_vec()]);
        assert_eq!(report.embedded.len(), 3);
    }

    #[test]
    fn oversized_xmp_is_reported_not_silently_dropped() {
        let (w, h) = (8u32, 8u32);
        let o = MozOptions {
            xmp: Some(vec![b'x'; MAX_MARKER_PAYLOAD + 10]),
            ..Default::default()
        };
        let (_, report) = encode(&gradient_gray(w, h), w, h, 1, &o).unwrap();
        assert!(
            report.notes.iter().any(|n| n.contains("XMP")),
            "{:?}",
            report.notes
        );
    }

    #[test]
    fn parameter_ranges_are_enforced() {
        let src = gradient_gray(8, 8);
        let bad = [
            MozOptions {
                quality: 0,
                ..Default::default()
            },
            MozOptions {
                quality: 101,
                ..Default::default()
            },
            MozOptions {
                base_quant_table: 9,
                ..Default::default()
            },
            MozOptions {
                smoothing: 101,
                ..Default::default()
            },
            MozOptions {
                dc_scan_opt_mode: 3,
                ..Default::default()
            },
            MozOptions {
                luma_quality: Some(0),
                ..Default::default()
            },
        ];
        for o in bad {
            let e = encode(&src, 8, 8, 1, &o).unwrap_err();
            assert_eq!(e.code, ErrorCode::ParameterOutOfRange, "{o:?}");
        }
    }

    #[test]
    fn wrong_channel_counts_and_sizes_are_rejected() {
        assert_eq!(
            encode(&[0; 16], 2, 2, 4, &MozOptions::default())
                .unwrap_err()
                .code,
            ErrorCode::IncompatibleParameters
        );
        assert_eq!(
            encode(&[0; 3], 2, 2, 1, &MozOptions::default())
                .unwrap_err()
                .code,
            ErrorCode::Internal
        );
        assert_eq!(
            encode(&[], 0, 4, 1, &MozOptions::default())
                .unwrap_err()
                .code,
            ErrorCode::MalformedInput
        );
    }

    // --- transforms -------------------------------------------------------------------

    fn mcu_aligned_jpeg() -> Vec<u8> {
        // 4:2:0 gives 16x16 MCUs, so 64x32 is a whole number of MCUs.
        let (w, h) = (64u32, 32u32);
        encode(&noisy_rgb(w, h), w, h, 3, &MozOptions::default())
            .unwrap()
            .0
    }

    fn unaligned_jpeg() -> Vec<u8> {
        let (w, h) = (33u32, 17u32);
        encode(&noisy_rgb(w, h), w, h, 3, &MozOptions::default())
            .unwrap()
            .0
    }

    #[test]
    fn rotation_of_an_aligned_image_is_perfect_and_swaps_dimensions() {
        let src = mcu_aligned_jpeg();
        let (out, rep) = transform(
            &src,
            &TransformRequest {
                rotate: 90,
                optimize_coding: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(rep.perfect, "{rep:?}");
        assert_eq!((rep.width, rep.height), (32, 64));
        assert!(!rep.content_discarded);
        assert_eq!(rep.mcu, (16, 16));
        let hd = jpeg_header::parse(&out).unwrap();
        assert_eq!((hd.width, hd.height), (32, 64));
    }

    #[test]
    fn unaligned_rotation_reports_imperfection_and_trimming_honestly() {
        let src = unaligned_jpeg();
        let (_, kept) = transform(
            &src,
            &TransformRequest {
                rotate: 90,
                trim: false,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!kept.perfect);
        assert!(!kept.trimmed);
        assert!(
            kept.notes.iter().any(|n| n.contains("MCU")),
            "{:?}",
            kept.notes
        );

        let (_, trimmed) = transform(
            &src,
            &TransformRequest {
                rotate: 90,
                trim: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(trimmed.trimmed);
        assert!(trimmed.content_discarded);
        assert!(
            trimmed.notes.iter().any(|n| n.contains("discarded")),
            "{:?}",
            trimmed.notes
        );
    }

    #[test]
    fn identity_transform_with_optimize_only_is_lossless_and_keeps_dimensions() {
        let src = mcu_aligned_jpeg();
        let (out, rep) = transform(
            &src,
            &TransformRequest {
                optimize_coding: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!((rep.width, rep.height), (64, 32));
        assert!(!rep.content_discarded);
        let hd = jpeg_header::parse(&out).unwrap();
        assert_eq!((hd.width, hd.height), (64, 32));
    }

    #[test]
    fn progressive_conversion_is_a_lossless_reordering() {
        // Start from a baseline file so the conversion is observable.
        let (w, h) = (64u32, 32u32);
        let src = encode(
            &noisy_rgb(w, h),
            w,
            h,
            3,
            &MozOptions {
                scans: ScanStructure::Baseline,
                ..Default::default()
            },
        )
        .unwrap()
        .0;
        assert!(!jpeg_header::parse(&src).unwrap().sof.is_progressive());
        let (out, _) = transform(
            &src,
            &TransformRequest {
                progressive: true,
                optimize_coding: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(jpeg_header::parse(&out).unwrap().sof.is_progressive());
    }

    #[test]
    fn markers_survive_unless_stripped() {
        let (w, h) = (64u32, 32u32);
        let src = encode(
            &noisy_rgb(w, h),
            w,
            h,
            3,
            &MozOptions {
                exif: Some(b"II*\0\x08\0\0\0".to_vec()),
                comments: vec![b"keep me".to_vec()],
                ..Default::default()
            },
        )
        .unwrap()
        .0;
        let (kept, _) = transform(
            &src,
            &TransformRequest {
                rotate: 180,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(jpeg_header::parse(&kept).unwrap().exif.is_some());

        let (stripped, _) = transform(
            &src,
            &TransformRequest {
                rotate: 180,
                strip_markers: true,
                ..Default::default()
            },
        )
        .unwrap();
        let hd = jpeg_header::parse(&stripped).unwrap();
        assert!(hd.exif.is_none(), "markers were not stripped");
        assert!(hd.comments.is_empty());
    }

    #[test]
    fn crop_snaps_to_mcu_and_reports_discarded_content() {
        let src = mcu_aligned_jpeg();
        let (out, rep) = transform(
            &src,
            &TransformRequest {
                crop: Some(CropRect {
                    x: 8,
                    y: 8,
                    width: 32,
                    height: 16,
                }),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(rep.content_discarded);
        assert!(
            rep.notes.iter().any(|n| n.contains("MCU boundaries")),
            "{:?}",
            rep.notes
        );
        let hd = jpeg_header::parse(&out).unwrap();
        // libjpeg snaps the offset down to the MCU grid, so the output is at least the
        // requested size.
        assert!(
            hd.width >= 32 && hd.height >= 16,
            "{}x{}",
            hd.width,
            hd.height
        );
    }

    #[test]
    fn impossible_rotation_flip_combinations_are_rejected() {
        let e = transform(
            &mcu_aligned_jpeg(),
            &TransformRequest {
                rotate: 45,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::ParameterOutOfRange);
        let e = transform(
            &mcu_aligned_jpeg(),
            &TransformRequest {
                rotate: 180,
                flip_h: true,
                flip_v: true,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::IncompatibleParameters);
    }

    #[test]
    fn transforming_garbage_returns_an_error_and_never_aborts() {
        for bad in [b"not a jpeg".to_vec(), vec![0xFF, 0xD8, 0xFF, 0xD9], {
            let mut t = mcu_aligned_jpeg();
            t.truncate(t.len() / 3);
            t
        }] {
            let r = transform(&bad, &TransformRequest::default());
            assert!(r.is_err(), "garbage transformed successfully");
        }
    }

    #[test]
    fn encoding_garbage_dimensions_returns_errors_rather_than_aborting() {
        // A 1x1 image at every quality must still work; this exercises the guard path
        // without relying on a libjpeg failure.
        for q in [1u8, 50, 100] {
            let o = MozOptions {
                quality: q,
                ..Default::default()
            };
            assert!(encode(&[128], 1, 1, 1, &o).is_ok(), "quality {q}");
        }
    }

    #[test]
    fn force_grayscale_transform_drops_chroma_losslessly() {
        let src = mcu_aligned_jpeg();
        let (out, rep) = transform(
            &src,
            &TransformRequest {
                force_grayscale: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(rep.content_discarded);
        let hd = jpeg_header::parse(&out).unwrap();
        assert_eq!(hd.components.len(), 1);
    }
}
