//! `do-worker` — the isolated codec process.
//!
//! Usage: `do-worker --scratch <dir> --native <dir> [--vips-concurrency N]`
//!
//! Protocol: length-prefixed JSON frames (see `do-protocol`) on stdin/stdout. Diagnostics
//! go to stderr as `tracing` lines. Pixel data never travels in a frame; artifacts are
//! written under `--scratch` and returned as [`do_protocol::ArtifactRef`].
//!
//! ## Threading
//!
//! One request is executed at a time — libvips wants a single client per process and the
//! codec adapters are written for that assumption. But `Cancel` frames have to be *read*
//! while a request is running, so stdin is drained by a dedicated reader thread:
//!
//! * a `Cancel { request_id }` for the in-flight request trips its [`do_pipeline::Cancel`]
//!   token immediately; the id is also remembered so a cancel that arrives before the
//!   request is dequeued still takes effect and is answered exactly once;
//! * everything else is queued for the executor loop.
//!
//! ## Failure containment
//!
//! Each dispatch runs inside [`std::panic::catch_unwind`]. A panicking codec adapter
//! becomes `Response::Error` with code `Internal` and the worker keeps serving — the
//! process is only torn down by `Shutdown`, by EOF on stdin, or by the scheduler killing
//! it after a timeout.
//!
//! ## Logging
//!
//! stderr only, bounded by the scheduler's ring buffer on the other end. Log lines carry
//! request ids, operation names, byte counts and durations — never image contents and
//! never metadata values (which can hold names, GPS and serial numbers).

#![forbid(unsafe_code)]

use do_pipeline::{Cancel, Env, ProgressSink};
use do_protocol::{
    read_frame, validate_rel_path, write_frame, ArtifactRef, Frame, Hello, Request, RequestFrame,
    Response, ResponseFrame, PROTOCOL_VERSION,
};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::job::{Progress, Stage};
use do_types::preview::{PixelBufferDesc, SampleFormat};
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};

/// How many cancelled request ids to remember (bounded so a long session cannot grow).
const CANCELLED_MEMORY: usize = 512;

/// The process-wide codec registry, built once from `--native`.
///
/// `do_pipeline::provider::resolve` would otherwise construct a `DoCodecsProvider` — and
/// with it a fresh libvips handle and a fresh helper-executable probe — on **every**
/// request. Installing one here means the whole worker process shares a single
/// [`do_codecs::context::CodecContext`], which is also what makes it safe for this file to
/// reach the registry directly for the two operations `do-pipeline` has no entry point for
/// (`Decode`, `Histograms`).
static CODECS: std::sync::OnceLock<Arc<do_pipeline::provider::DoCodecsProvider>> =
    std::sync::OnceLock::new();

/// Install the codec registry for this process. Called once, from `main`.
fn install_codecs(native_bin_dir: &Path, limits: do_types::capability::ResourceLimits) {
    let provider = Arc::new(do_pipeline::provider::DoCodecsProvider::new(
        native_bin_dir,
        limits,
    ));
    let _ = CODECS.set(provider.clone());
    do_pipeline::provider::install(provider);
}

/// The shared codec context, for the few operations that talk to the registry directly.
fn codec_context(env: &Env<'_>) -> do_codecs::context::CodecContext {
    match CODECS.get() {
        Some(p) => p.context().clone(),
        // Only reachable if a dispatch runs before `main` installed the registry (the unit
        // tests do not, but a future caller might). Building one here is correct, just not
        // shared.
        None => {
            do_codecs::context::CodecContext::new(&env.native_dir).with_limits(env.limits.clone())
        }
    }
}

// ---------------------------------------------------------------------------------------
// argument parsing
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Args {
    scratch: PathBuf,
    native: PathBuf,
    vips_concurrency: Option<u32>,
}

fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut scratch = None;
    let mut native = None;
    let mut vips_concurrency = None;
    let mut i = 0;
    while i < argv.len() {
        let take = |i: &mut usize, what: &str| -> Result<String, String> {
            *i += 1;
            argv.get(*i)
                .cloned()
                .ok_or_else(|| format!("{what} requires a value"))
        };
        match argv[i].as_str() {
            "--scratch" => scratch = Some(PathBuf::from(take(&mut i, "--scratch")?)),
            "--native" => native = Some(PathBuf::from(take(&mut i, "--native")?)),
            "--vips-concurrency" => {
                let v = take(&mut i, "--vips-concurrency")?;
                vips_concurrency = Some(
                    v.parse::<u32>()
                        .map_err(|_| format!("--vips-concurrency expects a number, got {v:?}"))?,
                );
            }
            "--version" | "-V" => return Err("version".into()),
            other => return Err(format!("unknown argument {other:?}")),
        }
        i += 1;
    }
    Ok(Args {
        scratch: scratch.ok_or("--scratch is required")?,
        native: native.ok_or("--native is required")?,
        vips_concurrency,
    })
}

fn identity() -> String {
    // Deliberately not a fabricated target triple: only what the standard library can
    // actually tell us about this build.
    format!(
        "do-worker {} {} {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH,
        std::env::consts::OS
    )
}

// ---------------------------------------------------------------------------------------
// framed output
// ---------------------------------------------------------------------------------------

/// Serialises access to stdout: the executor loop and the progress sink both write frames.
struct Out {
    inner: Mutex<Box<dyn Write + Send>>,
    seq: AtomicU64,
}

impl Out {
    fn new(w: Box<dyn Write + Send>) -> Self {
        Self {
            inner: Mutex::new(w),
            seq: AtomicU64::new(0),
        }
    }

    fn send(&self, request_id: u64, response: Response) {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst);
        let frame = Frame::Response(ResponseFrame {
            request_id,
            seq,
            response,
        });
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Err(e) = write_frame(&mut *guard, &frame) {
            // stdout is gone (the app died or closed the pipe): nothing useful is left to do.
            tracing::error!(error = %e, "could not write a response frame; exiting");
            std::process::exit(3);
        }
    }

    fn hello(&self) {
        let frame = Frame::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            identity: identity(),
            pid: std::process::id(),
        });
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if write_frame(&mut *guard, &frame).is_err() {
            std::process::exit(2);
        }
    }
}

/// Progress sink that turns pipeline callbacks into `Response::Progress` frames.
struct FrameProgress {
    out: Arc<Out>,
    request_id: u64,
}

impl ProgressSink for FrameProgress {
    fn report(&mut self, stage: Stage, progress: Progress, message: Option<String>) {
        self.out.send(
            self.request_id,
            Response::Progress {
                stage,
                progress,
                message,
            },
        );
    }
}

// ---------------------------------------------------------------------------------------
// cancellation bookkeeping shared with the reader thread
// ---------------------------------------------------------------------------------------

#[derive(Default)]
struct CancelState {
    inflight: Option<(u64, Cancel)>,
    cancelled: HashSet<u64>,
    order: std::collections::VecDeque<u64>,
}

impl CancelState {
    fn note_cancel(&mut self, id: u64) {
        if let Some((cur, token)) = &self.inflight {
            if *cur == id {
                token.cancel();
            }
        }
        if self.cancelled.insert(id) {
            self.order.push_back(id);
            while self.order.len() > CANCELLED_MEMORY {
                if let Some(old) = self.order.pop_front() {
                    self.cancelled.remove(&old);
                }
            }
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

// ---------------------------------------------------------------------------------------
// artifacts
// ---------------------------------------------------------------------------------------

/// Turn an absolute path inside the scratch directory into an [`ArtifactRef`].
///
/// The relative path is normalised to forward slashes so the app can resolve it on any
/// platform, and validated so a buggy adapter cannot hand back something outside scratch.
fn artifact_ref(scratch: &Path, path: &Path) -> DoResult<ArtifactRef> {
    let rel = path.strip_prefix(scratch).map_err(|_| {
        DoError::new(
            ErrorCode::ProtocolError,
            "an engine produced an artifact outside the scratch directory",
        )
        .with_detail(format!(
            "artifact {} is not under {}",
            path.display(),
            scratch.display()
        ))
    })?;
    let rel_path = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/");
    validate_rel_path(&rel_path)?;
    let bytes = std::fs::metadata(path)
        .map_err(|e| {
            DoError::new(
                ErrorCode::Io,
                format!("could not stat artifact {}: {e}", rel_path),
            )
        })?
        .len();
    let digest = hash_file(path)?;
    Ok(ArtifactRef {
        rel_path,
        bytes,
        digest,
    })
}

fn hash_file(path: &Path) -> DoResult<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// Resolve a handle that the pipeline filled in with a scratch-relative path.
fn artifact_for_handle(scratch: &Path, handle: &str) -> DoResult<ArtifactRef> {
    validate_rel_path(handle)?;
    let path = scratch.join(handle);
    artifact_ref(scratch, &path)
}

// ---------------------------------------------------------------------------------------
// dispatch
// ---------------------------------------------------------------------------------------

fn dispatch(
    args: &Args,
    limits: do_types::capability::ResourceLimits,
    out: &Arc<Out>,
    request_id: u64,
    request: Request,
    cancel: Cancel,
) -> Response {
    let mut progress = FrameProgress {
        out: out.clone(),
        request_id,
    };
    let mut env = Env {
        native_dir: args.native.clone(),
        scratch_dir: args.scratch.clone(),
        cancel,
        progress: &mut progress,
        limits,
    };
    let scratch = args.scratch.clone();

    let result: DoResult<Response> = match request {
        Request::Probe => do_pipeline::probe(&mut env).and_then(|registry| {
            Ok(Response::Capabilities {
                registry_json: serde_json::to_string(&registry).map_err(DoError::from)?,
            })
        }),
        Request::Inspect { path } => {
            do_pipeline::inspect(&mut env, Path::new(&path)).map(Response::Inspected)
        }
        Request::Decode {
            path,
            frame,
            max_edge,
        } => decode(&mut env, Path::new(&path), frame, max_edge).map(Response::Decoded),
        Request::Validate { path, settings } => {
            do_pipeline::validate(&mut env, Path::new(&path), &settings).map(
                |(changes, errors, warnings)| Response::Validated {
                    changes,
                    errors,
                    warnings,
                },
            )
        }
        Request::Export {
            path,
            settings,
            masks,
            frame,
            reuse_cache_key,
        } => do_pipeline::export(
            &mut env,
            Path::new(&path),
            &settings,
            &masks,
            frame,
            reuse_cache_key.as_deref(),
        )
        .and_then(|o| {
            let artifact = artifact_ref(&scratch, &o.artifact)?;
            let mut extra = Vec::with_capacity(o.extra.len());
            for (index, p) in &o.extra {
                extra.push((*index, artifact_ref(&scratch, p)?));
            }
            let sidecar = match &o.sidecar {
                Some(p) => Some(artifact_ref(&scratch, p)?),
                None => None,
            };
            Ok(Response::Exported {
                artifact,
                cache_key: o.cache_key,
                verification: o.verification,
                changes: o.changes,
                engines: o.engines,
                extra,
                metadata_changes: o.metadata_changes,
                sidecar,
            })
        }),
        Request::Preview(req) => {
            // `source_path` is filled in by the app after it authorised the item id; a
            // request without it is a protocol error, never a guess at a path.
            let Some(path) = req.source_path.clone() else {
                return Response::Error(
                    DoError::new(
                        ErrorCode::ProtocolError,
                        "Preview request arrived without a resolved source path",
                    )
                    .with_detail("PreviewRequest.source_path was None"),
                );
            };
            do_pipeline::preview(&mut env, Path::new(&path), &req).and_then(|result| {
                let mut artifacts = Vec::new();
                let mut push = |handle: &str| -> DoResult<()> {
                    if handle.is_empty() {
                        return Ok(());
                    }
                    if artifacts
                        .iter()
                        .any(|(h, _): &(String, ArtifactRef)| h == handle)
                    {
                        return Ok(());
                    }
                    let a = artifact_for_handle(&scratch, handle)?;
                    artifacts.push((handle.to_string(), a));
                    Ok(())
                };
                push(&result.output_display.handle)?;
                push(&result.reference_display.handle)?;
                push(&result.original_display.handle)?;
                if let Some(s) = &result.output_samples {
                    push(&s.handle)?;
                }
                if let Some(e) = &result.encoded_artifact {
                    push(e)?;
                }
                Ok(Response::Previewed { result, artifacts })
            })
        }
        Request::Metrics(req) => {
            do_metrics::measure(&args.native, &scratch, &req).and_then(|result| {
                let mut artifacts = Vec::new();
                for map in &result.maps {
                    let h = &map.display.handle;
                    if !h.is_empty()
                        && !artifacts
                            .iter()
                            .any(|(x, _): &(String, ArtifactRef)| x == h)
                    {
                        artifacts.push((h.clone(), artifact_for_handle(&scratch, h)?));
                    }
                }
                Ok(Response::Measured { result, artifacts })
            })
        }
        Request::Histograms {
            path,
            settings,
            masks,
            frame,
            encoded_artifact,
        } => histograms(
            &mut env,
            Path::new(&path),
            &settings,
            &masks,
            frame,
            encoded_artifact.as_deref(),
        )
        .map(|set| Response::Histograms { set }),
        Request::Thumbnail { path, long_edge } => {
            do_pipeline::thumbnail(&mut env, Path::new(&path), long_edge).and_then(|t| {
                let artifact = artifact_ref(&scratch, &t.artifact)?;
                Ok(Response::Thumbnail {
                    samples: PixelBufferDesc {
                        handle: artifact.rel_path.clone(),
                        width: t.width,
                        height: t.height,
                        channels: 4,
                        format: SampleFormat::U8,
                        stride: t.width.saturating_mul(4),
                        premultiplied: false,
                        interpretation: "srgb8-display".to_string(),
                    },
                    artifact,
                })
            })
        }
        // Handled by the reader thread / executor loop, never here.
        Request::Cancel { .. } | Request::Shutdown => Ok(Response::Bye),
    };

    match result {
        Ok(r) => r,
        Err(e) if e.code == ErrorCode::Canceled => Response::Canceled,
        Err(e) => Response::Error(e),
    }
}

/// Decode one frame at source precision and write its samples into the scratch directory.
///
/// The buffer is the raster's own bytes, in native (little-endian) order, with no display
/// transform and no precision change: a 16-bit source produces a `u16` buffer and the
/// descriptor says so. `interpretation` records what the samples actually are, including
/// whether an ICC profile or CICP signalling came with them, so the app can never present
/// them as sRGB by default.
///
/// `max_edge` reduces the frame *after* decoding. The protocol allows shrink-on-load, but
/// the `Decoder` trait has no reduced-decode parameter, so the honest description is "a
/// full decode followed by a colour-managed reduction" — correct, not faster. The
/// descriptor's dimensions are the reduced ones.
fn decode(
    env: &mut Env<'_>,
    path: &Path,
    frame: u32,
    max_edge: Option<u32>,
) -> DoResult<do_protocol::DecodedFrame> {
    use do_codecs::api::FrameSelection;
    use do_raster::Samples;

    let ctx = codec_context(env);
    let limits = env.limits.clone();
    let cancel = env.cancel.clone();
    let is_cancelled = move || cancel.is_cancelled();

    let (_, decoder) = do_codecs::registry::decoder_for_path(&ctx, path)?;
    env.progress
        .report(Stage::Decoding, Progress::Indeterminate, None);
    let decoded = decoder.decode(path, FrameSelection::Index(frame), &limits, &is_cancelled)?;
    let raster = decoded.first()?.clone();

    let raster = match max_edge {
        None => raster,
        Some(0) => {
            return Err(DoError::new(
                ErrorCode::ParameterOutOfRange,
                "a reduced decode needs a positive maximum edge",
            ))
        }
        Some(edge) => {
            let vips = do_vips::Vips::load(&env.native_dir)?;
            let plan = do_pipeline::geometry::plan_resize(
                &do_types::geometry::ResizeMode::LongEdge { pixels: edge },
                do_types::geometry::RoundingPolicy::Nearest,
                false,
                raster.width,
                raster.height,
            )?;
            do_pipeline::resample::resize_raster(
                vips,
                &raster,
                &plan,
                do_types::geometry::ResampleKernel::Lanczos3,
                true,
            )?
        }
    };

    let bytes_per_sample = raster.samples.bytes_per_sample();
    let stride = (raster.width as usize)
        .checked_mul(raster.channels as usize)
        .and_then(|n| n.checked_mul(bytes_per_sample))
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| DoError::internal("the decoded row length overflowed"))?;

    let name = format!(
        "decode.{}.{frame}.{}x{}.samples",
        do_codecs::digest_hex(&decoded.info.file_digest.as_bytes()[..32]),
        raster.width,
        raster.height
    );
    let out_path = env.scratch_dir.join(&name);
    std::fs::write(&out_path, raster.samples.as_bytes()).map_err(|e| {
        DoError::io(format!(
            "the decoded samples could not be written to {}: {e}",
            out_path.display()
        ))
    })?;
    let artifact = artifact_ref(&env.scratch_dir, &out_path)?;

    Ok(do_protocol::DecodedFrame {
        index: frame,
        samples: PixelBufferDesc {
            handle: artifact.rel_path.clone(),
            width: raster.width,
            height: raster.height,
            channels: raster.channels,
            format: match raster.samples {
                Samples::U8(_) => SampleFormat::U8,
                Samples::U16(_) => SampleFormat::U16,
                Samples::F32(_) => SampleFormat::F32,
            },
            stride,
            premultiplied: matches!(raster.alpha, do_types::inspect::AlphaMode::Premultiplied),
            interpretation: source_interpretation(&raster),
        },
        artifact,
    })
}

/// A short, factual description of what a source-referred buffer holds.
///
/// Never "sRGB" unless the samples really are tagged that way — an untagged buffer is
/// described as untagged, which is what lets the app refuse to guess.
fn source_interpretation(raster: &do_raster::Raster) -> String {
    let model = format!("{:?}", raster.model).to_lowercase();
    let precision = format!("{:?}", raster.source_precision).to_lowercase();
    let space = if raster.color.icc.is_some() {
        "embedded-icc"
    } else if raster.color.cicp.is_some() {
        "cicp-signalled"
    } else {
        "untagged"
    };
    let linear = if raster.color.linear { "-linear" } else { "" };
    format!("source-referred {model} {precision} {space}{linear}")
}

/// Source-referred histograms of source, processed reference and (optionally) the decoded
/// output.
///
/// This re-runs the decode and the processing chain rather than caching rasters between
/// requests: a worker holds one request at a time and a cached 100-megapixel float raster
/// would dominate the process's memory for the sake of a dialog the user may never open.
/// The distributions are computed from the samples **as stored** — no display transform is
/// applied anywhere in here, which is the whole point of the command.
fn histograms(
    env: &mut Env<'_>,
    path: &Path,
    settings: &do_types::settings::ExportSettings,
    masks: &do_types::settings::ProtectionMasks,
    frame: Option<u32>,
    encoded_artifact: Option<&str>,
) -> DoResult<do_types::metrics::HistogramSet> {
    use do_codecs::api::FrameSelection;

    let ctx = codec_context(env);
    let limits = env.limits.clone();
    let cancel = env.cancel.clone();
    let is_cancelled = move || cancel.is_cancelled();

    let (_, decoder) = do_codecs::registry::decoder_for_path(&ctx, path)?;
    let info = decoder.inspect(path, &limits)?;
    let decoded = decoder.decode(
        path,
        FrameSelection::Index(frame.unwrap_or(0)),
        &limits,
        &is_cancelled,
    )?;
    let source = decoded.first()?.clone();

    let vips = do_vips::Vips::load(&env.native_dir)?;
    let store = do_color::ProfileStore::new();
    let processed = do_pipeline::process_frame(
        vips,
        &store,
        &source,
        settings,
        masks,
        info.orientation
            .unwrap_or(do_types::geometry::Orientation::NORMAL),
        &env.cancel,
    )?;

    // The decoded-output distribution only exists when a *complete* artifact does. An
    // approximate preview has no such artifact, and estimating one would be exactly the
    // kind of invented number the histogram dialog is there to avoid.
    let output_raster = match encoded_artifact {
        None => None,
        Some(rel) => {
            validate_rel_path(rel)?;
            let artifact_path = env.scratch_dir.join(rel);
            let (_, out_decoder) = do_codecs::registry::decoder_for_path(&ctx, &artifact_path)?;
            let out = out_decoder.decode(
                &artifact_path,
                FrameSelection::Index(0),
                &limits,
                &is_cancelled,
            )?;
            Some(out.first()?.clone())
        }
    };

    let (source_h, processed_h, output_h) = do_pipeline::histograms(
        &source,
        &processed.raster,
        output_raster.as_ref(),
        // Source-referred: the rasters above are at their own precision in their own
        // space, and nothing here has run a display transform.
        false,
    );
    Ok(do_types::metrics::HistogramSet {
        source: source_h,
        processed: processed_h,
        decoded_output: output_h,
    })
}

fn op_name(r: &Request) -> &'static str {
    match r {
        Request::Probe => "probe",
        Request::Inspect { .. } => "inspect",
        Request::Decode { .. } => "decode",
        Request::Validate { .. } => "validate",
        Request::Export { .. } => "export",
        Request::Preview(_) => "preview",
        Request::Metrics(_) => "metrics",
        Request::Histograms { .. } => "histograms",
        Request::Thumbnail { .. } => "thumbnail",
        Request::Cancel { .. } => "cancel",
        Request::Shutdown => "shutdown",
    }
}

// ---------------------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------------------

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&argv) {
        Ok(a) => a,
        Err(e) if e == "version" => {
            println!("{}", identity());
            return;
        }
        Err(e) => {
            eprintln!("do-worker: {e}");
            eprintln!("usage: do-worker --scratch <dir> --native <dir> [--vips-concurrency N]");
            std::process::exit(64); // EX_USAGE
        }
    };

    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_target(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("DO_WORKER_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    // libvips reads VIPS_CONCURRENCY when it initialises its thread pool. The scheduler
    // decides the value (worker count × threads must fit the machine); an explicit
    // argument wins over an inherited environment variable.
    if let Some(n) = args.vips_concurrency {
        std::env::set_var("VIPS_CONCURRENCY", n.to_string());
    }
    let concurrency = std::env::var("VIPS_CONCURRENCY").unwrap_or_else(|_| "unset".into());

    if let Err(e) = std::fs::create_dir_all(&args.scratch) {
        eprintln!(
            "do-worker: cannot create scratch directory {}: {e}",
            args.scratch.display()
        );
        std::process::exit(66); // EX_NOINPUT
    }
    if !args.native.is_dir() {
        // Not fatal: the capability probe reports which engines are missing. Logged so a
        // support bundle shows the wrong path immediately.
        tracing::warn!(
            native_dir = %args.native.display(),
            "native directory does not exist; engines loaded from it will report as unavailable"
        );
    }

    // Register the bundle directory with the OS loader and pre-load the delay-loaded
    // libjxl DLLs, before any codec call can reach a libjxl entry point.
    //
    // This is also what tells the rest of the process where the bundle is: the adapters
    // that link an import library have no `CodecContext` to consult and go through
    // `do_codecs::context::ensure_native_discovered()`, which prefers the directory
    // registered here over `DO_NATIVE_DIR`. So a worker started with `--native` and no
    // environment variable at all — including one whose bundle is flat, as an installed
    // application's is — resolves to its own bundle. Until integration pass I1 the
    // environment won that race and this file had to derive a `DO_NATIVE_DIR` root from
    // `--native` to compensate; that work-around is gone.
    //
    // A failure here is *not* fatal: the capability probe is the right place to report
    // "JPEG XL is unavailable in this installation", and the other engines still work.
    let limits = do_types::capability::ResourceLimits::default();
    if let Err(e) = do_codecs::context::ensure_native_loaded(&args.native) {
        tracing::warn!(
            native_dir = %args.native.display(),
            error = %e,
            "the bundled native libraries could not be registered with the loader; engines \
             that need them will report as unavailable"
        );
    }
    install_codecs(&args.native, limits.clone());

    let out = Arc::new(Out::new(Box::new(std::io::stdout())));
    out.hello();
    tracing::info!(
        identity = %identity(),
        protocol = PROTOCOL_VERSION,
        scratch = %args.scratch.display(),
        native = %args.native.display(),
        vips_concurrency = %concurrency,
        "worker ready"
    );

    let state = Arc::new(Mutex::new(CancelState::default()));
    let (tx, rx) = mpsc::channel::<RequestFrame>();

    // ---- reader thread ---------------------------------------------------------------
    let reader_state = state.clone();
    let reader_out = out.clone();
    let reader = std::thread::Builder::new()
        .name("do-worker-stdin".into())
        .spawn(move || {
            let mut stdin = std::io::stdin().lock();
            loop {
                match read_frame(&mut stdin) {
                    Ok(None) => {
                        tracing::info!("stdin closed");
                        break;
                    }
                    Ok(Some(Frame::Request(rf))) => {
                        if let Request::Cancel { request_id } = rf.request {
                            lock(&reader_state).note_cancel(request_id);
                            continue;
                        }
                        if tx.send(rf).is_err() {
                            break;
                        }
                    }
                    Ok(Some(Frame::Hello(h))) => {
                        if h.protocol_version != PROTOCOL_VERSION {
                            reader_out.send(
                                0,
                                Response::Error(DoError::new(
                                    ErrorCode::ProtocolError,
                                    format!(
                                        "protocol version mismatch: app {} vs worker {}",
                                        h.protocol_version, PROTOCOL_VERSION
                                    ),
                                )),
                            );
                            std::process::exit(4);
                        }
                    }
                    Ok(Some(Frame::Response(_))) => {
                        tracing::warn!("ignoring a response frame received on stdin");
                    }
                    Err(e) => {
                        reader_out.send(0, Response::Error(e));
                        break;
                    }
                }
            }
        })
        .expect("spawn stdin reader");

    // ---- executor loop ---------------------------------------------------------------
    while let Ok(rf) = rx.recv() {
        let RequestFrame {
            request_id,
            request,
        } = rf;

        if matches!(request, Request::Shutdown) {
            out.send(request_id, Response::Bye);
            tracing::info!(request_id, "shutdown requested");
            break;
        }

        // A cancel may have arrived before we dequeued the request.
        {
            let mut s = lock(&state);
            if s.cancelled.remove(&request_id) {
                drop(s);
                out.send(request_id, Response::Canceled);
                continue;
            }
        }

        let cancel = Cancel::new();
        lock(&state).inflight = Some((request_id, cancel.clone()));

        let op = op_name(&request);
        let started = std::time::Instant::now();
        let args_for_call = args.clone();
        let out_for_call = out.clone();
        let cancel_for_call = cancel.clone();
        let limits_for_call = limits.clone();
        let response = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            dispatch(
                &args_for_call,
                limits_for_call,
                &out_for_call,
                request_id,
                request,
                cancel_for_call,
            )
        })) {
            Ok(r) => r,
            Err(payload) => {
                let what = panic_message(payload.as_ref());
                tracing::error!(request_id, op, panic = %what, "codec adapter panicked");
                Response::Error(
                    DoError::new(
                        ErrorCode::Internal,
                        "An internal error occurred while processing this image",
                    )
                    .with_detail(format!("{op} panicked: {what}"))
                    .with_suggestion(
                        "The image was not modified. Please report this with the file if you can.",
                    ),
                )
            }
        };

        lock(&state).inflight = None;
        // A cancel that raced the completion must not leave a stale entry behind.
        lock(&state).cancelled.remove(&request_id);

        tracing::info!(
            request_id,
            op,
            elapsed_ms = started.elapsed().as_millis() as u64,
            outcome = response_kind(&response),
            "request finished"
        );
        out.send(request_id, response);
    }

    drop(rx);
    // The reader thread exits on EOF. We deliberately do not join it: if the app is still
    // holding stdin open, `read_frame` would block forever and delay a clean shutdown.
    drop(reader);
    tracing::info!("worker exiting");
}

fn response_kind(r: &Response) -> &'static str {
    match r {
        Response::Progress { .. } => "progress",
        Response::Capabilities { .. } => "capabilities",
        Response::Inspected(_) => "inspected",
        Response::Decoded(_) => "decoded",
        Response::Validated { .. } => "validated",
        Response::Exported { .. } => "exported",
        Response::Previewed { .. } => "previewed",
        Response::Measured { .. } => "measured",
        Response::Histograms { .. } => "histograms",
        Response::Thumbnail { .. } => "thumbnail",
        Response::Canceled => "canceled",
        Response::Error(_) => "error",
        Response::Bye => "bye",
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Result<Args, String> {
        parse_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn parses_the_scheduler_argument_array() {
        let a = args(&["--scratch", "/s", "--native", "/n"]).unwrap();
        assert_eq!(a.scratch, PathBuf::from("/s"));
        assert_eq!(a.native, PathBuf::from("/n"));
        assert_eq!(a.vips_concurrency, None);

        let a = args(&[
            "--scratch",
            "/s",
            "--native",
            "/n",
            "--vips-concurrency",
            "3",
        ])
        .unwrap();
        assert_eq!(a.vips_concurrency, Some(3));
    }

    #[test]
    fn rejects_bad_arguments() {
        assert!(args(&[]).unwrap_err().contains("--scratch"));
        assert!(args(&["--scratch", "/s"]).unwrap_err().contains("--native"));
        assert!(args(&["--scratch"])
            .unwrap_err()
            .contains("requires a value"));
        assert!(args(&["--nope"]).unwrap_err().contains("unknown argument"));
        assert!(args(&[
            "--scratch",
            "/s",
            "--native",
            "/n",
            "--vips-concurrency",
            "x"
        ])
        .unwrap_err()
        .contains("expects a number"));
    }

    #[test]
    fn artifact_refs_are_scratch_relative_with_forward_slashes() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = dir.path();
        let nested = scratch.join("previews");
        std::fs::create_dir_all(&nested).unwrap();
        let file = nested.join("out.bin");
        std::fs::write(&file, b"abcdef").unwrap();

        let a = artifact_ref(scratch, &file).unwrap();
        assert_eq!(a.rel_path, "previews/out.bin");
        assert_eq!(a.bytes, 6);
        assert_eq!(a.digest, blake3::hash(b"abcdef").to_hex().to_string());

        let resolved = artifact_for_handle(scratch, "previews/out.bin").unwrap();
        assert_eq!(resolved, a);
    }

    #[test]
    fn artifacts_outside_the_scratch_directory_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = dir.path().join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        let outside = dir.path().join("elsewhere.bin");
        std::fs::write(&outside, b"x").unwrap();
        let e = artifact_ref(&scratch, &outside).unwrap_err();
        assert_eq!(e.code, ErrorCode::ProtocolError);

        assert_eq!(
            artifact_for_handle(&scratch, "../elsewhere.bin")
                .unwrap_err()
                .code,
            ErrorCode::ProtocolError
        );
    }

    #[test]
    fn cancel_state_matches_inflight_and_stays_bounded() {
        let mut s = CancelState::default();
        let token = Cancel::new();
        s.inflight = Some((7, token.clone()));
        s.note_cancel(7);
        assert!(token.is_cancelled());

        // A cancel for a request that has not started yet is remembered.
        s.note_cancel(8);
        assert!(s.cancelled.contains(&8));

        for i in 0..(CANCELLED_MEMORY as u64 + 50) {
            s.note_cancel(1000 + i);
        }
        assert_eq!(s.cancelled.len(), CANCELLED_MEMORY);
        assert_eq!(s.order.len(), CANCELLED_MEMORY);
    }
}
