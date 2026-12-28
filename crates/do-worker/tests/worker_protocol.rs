//! Integration test against the real `do-worker` process.
//!
//! This spawns the compiled binary exactly the way `do-scheduler` does — exact path,
//! argument array, piped stdio, no shell — and exercises the protocol end to end.
//!
//! # Two kinds of test in here
//!
//! * **Process-level behaviour** (handshake, id correlation, cancel-before-dequeue, usage
//!   errors, clean shutdown) runs with an *empty* native directory. It has to keep working
//!   when the engines are missing, because that is what an incomplete installation looks
//!   like, and the worker's job there is to report rather than crash.
//! * **Real engine behaviour** (`Probe`, `Inspect`, `Decode`) needs the bundled native
//!   runtime and is gated on `DO_NATIVE_DIR` resolving to a real `bin` directory
//!   (`.cargo/config.toml` sets it for every cargo invocation in this repository). When it
//!   does not, those tests report why and skip rather than passing vacuously — a green
//!   test that never touched libvips would be worse than no test.

use do_protocol::{
    read_frame, write_frame, Frame, Hello, Request, RequestFrame, Response, PROTOCOL_VERSION,
};
use do_types::error::ErrorCode;
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

/// The repository root, from this crate's manifest directory.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/do-worker has a grandparent")
        .to_path_buf()
}

/// The bundled native `bin` directory, or `None` when this checkout has no bundle.
fn native_bin_dir() -> Option<PathBuf> {
    do_vips::default_native_bin_dir().filter(|p| p.is_dir())
}

/// `true` (and a printed reason) when the engine-backed tests cannot run here.
fn skip_without_bundle() -> bool {
    if native_bin_dir().is_some() {
        return false;
    }
    eprintln!(
        "SKIPPED: no native bundle at DO_NATIVE_DIR ({:?}); run scripts/fetch-native.ps1",
        std::env::var("DO_NATIVE_DIR").ok()
    );
    true
}

struct Worker {
    child: Child,
    stdin: BufWriter<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    scratch: tempfile::TempDir,
}

impl Worker {
    /// A worker with an empty native directory: engines are absent by construction.
    fn start() -> Worker {
        let scratch = tempfile::tempdir().expect("scratch dir");
        let native = scratch.path().join("native");
        std::fs::create_dir_all(&native).unwrap();
        Self::spawn(scratch, &native)
    }

    /// A worker pointed at the bundled native runtime.
    fn start_with_bundle() -> Worker {
        let scratch = tempfile::tempdir().expect("scratch dir");
        let native = native_bin_dir().expect("caller checked skip_without_bundle()");
        Self::spawn(scratch, &native)
    }

    fn spawn(scratch: tempfile::TempDir, native: &Path) -> Worker {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_do-worker"));
        cmd.args([
            "--scratch",
            &scratch.path().display().to_string(),
            "--native",
            &native.display().to_string(),
            "--vips-concurrency",
            "1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        // The same environment the app passes: the bundle first on PATH so the modules
        // libvips dlopens find their own dependencies (see `AppPaths::worker_env`).
        if cfg!(windows) {
            let existing = std::env::var("PATH").unwrap_or_default();
            cmd.env("PATH", format!("{};{existing}", native.display()));
        }
        let mut child = cmd.spawn().expect("spawn do-worker");
        let stdin = BufWriter::new(child.stdin.take().unwrap());
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Worker {
            child,
            stdin,
            stdout,
            scratch,
        }
    }

    fn send(&mut self, request_id: u64, request: Request) {
        write_frame(
            &mut self.stdin,
            &Frame::Request(RequestFrame {
                request_id,
                request,
            }),
        )
        .expect("write request");
        self.stdin.flush().unwrap();
    }

    /// Read frames until a non-progress response arrives, asserting the request id.
    fn recv_final(&mut self, request_id: u64) -> Response {
        loop {
            match read_frame(&mut self.stdout).expect("read frame") {
                Some(Frame::Response(rf)) => {
                    assert_eq!(
                        rf.request_id, request_id,
                        "response correlated to the wrong id"
                    );
                    if matches!(rf.response, Response::Progress { .. }) {
                        continue;
                    }
                    return rf.response;
                }
                Some(other) => panic!("unexpected frame: {other:?}"),
                None => panic!("worker closed stdout before answering {request_id}"),
            }
        }
    }

    /// Everything the child wrote to stderr, for a failure message.
    fn drain_stderr(&mut self) -> String {
        use std::io::Read;
        let mut s = String::new();
        if let Some(mut err) = self.child.stderr.take() {
            let _ = err.read_to_string(&mut s);
        }
        s
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn handshake(w: &mut Worker) -> Hello {
    match read_frame(&mut w.stdout).expect("read hello") {
        Some(Frame::Hello(h)) => h,
        other => panic!("expected Hello first, got {other:?}"),
    }
}

// =======================================================================================
// process-level behaviour (no engines needed)
// =======================================================================================

#[test]
fn handshake_reports_the_protocol_version_and_pid() {
    let mut w = Worker::start();
    let hello = handshake(&mut w);
    assert_eq!(hello.protocol_version, PROTOCOL_VERSION);
    assert!(
        hello.identity.starts_with("do-worker "),
        "{}",
        hello.identity
    );
    assert_ne!(hello.pid, 0);
    assert_eq!(hello.pid, w.child.id());
}

#[test]
fn an_unreadable_file_is_reported_structurally_rather_than_crashing_the_worker() {
    let mut w = Worker::start();
    handshake(&mut w);
    let file = w.scratch.path().join("a.png");
    std::fs::write(&file, b"not really a png").unwrap();

    w.send(
        1,
        Request::Inspect {
            path: file.display().to_string(),
        },
    );
    // With no engines the answer is "this build cannot read it"; with engines it is
    // "this is not a PNG". Either is a structured error with a code, which is the point:
    // a malformed file never produces a fabricated `ImageInfo` and never takes the
    // process down.
    match w.recv_final(1) {
        Response::Error(e) => assert!(
            matches!(
                e.code,
                ErrorCode::UnsupportedByEngine
                    | ErrorCode::UnrecognizedInput
                    | ErrorCode::MalformedInput
            ),
            "unexpected code {:?}: {}",
            e.code,
            e.message
        ),
        other => panic!("expected Error, got {other:?}"),
    }

    // …and the worker is still serving.
    w.send(2, Request::Shutdown);
    assert!(matches!(w.recv_final(2), Response::Bye));
}

#[test]
fn preview_without_a_resolved_source_path_is_a_protocol_error() {
    let mut w = Worker::start();
    handshake(&mut w);
    w.send(
        4,
        Request::Preview(do_types::preview::PreviewRequest {
            request_id: 4,
            item_id: "item-1".into(),
            settings: Default::default(),
            fidelity: do_types::preview::PreviewFidelity::Approximate,
            frame_index: 0,
            crop: None,
            max_edge: Some(512),
            source_path: None,
        }),
    );
    match w.recv_final(4) {
        Response::Error(e) => assert_eq!(e.code, ErrorCode::ProtocolError),
        other => panic!("expected Error, got {other:?}"),
    }
}

#[test]
fn several_requests_keep_their_ids_and_the_worker_stays_alive() {
    let mut w = Worker::start();
    handshake(&mut w);
    for id in [10u64, 11, 12] {
        w.send(
            id,
            Request::Inspect {
                path: w.scratch.path().join("missing.png").display().to_string(),
            },
        );
        assert!(matches!(w.recv_final(id), Response::Error(_)));
    }
    w.send(13, Request::Shutdown);
    assert!(matches!(w.recv_final(13), Response::Bye));
    let status = w.child.wait().expect("worker exits after Bye");
    assert!(status.success(), "worker exited with {status:?}");
}

#[test]
fn a_cancel_for_a_request_that_never_ran_is_answered_once() {
    let mut w = Worker::start();
    handshake(&mut w);
    // Cancel arrives before the request: the worker must remember it and answer Canceled
    // exactly once instead of running the work.
    w.send(20, Request::Cancel { request_id: 21 });
    w.send(21, Request::Probe);
    assert!(matches!(w.recv_final(21), Response::Canceled));
    // …and the worker is still healthy afterwards.
    w.send(22, Request::Shutdown);
    assert!(matches!(w.recv_final(22), Response::Bye));
}

#[test]
fn missing_arguments_exit_with_a_usage_error_and_no_frames() {
    let out = Command::new(env!("CARGO_BIN_EXE_do-worker"))
        .output()
        .expect("run do-worker with no arguments");
    assert_eq!(out.status.code(), Some(64), "expected EX_USAGE");
    assert!(out.stdout.is_empty(), "no frames on a usage error");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--scratch"), "{stderr}");
}

#[test]
fn an_artifact_path_outside_the_scratch_directory_is_refused_by_the_protocol_itself() {
    // The guard the worker applies to every artifact it returns, asserted directly: a
    // buggy adapter cannot hand the app a path outside the directory the app owns.
    assert!(do_protocol::validate_rel_path("previews/a.rgba").is_ok());
    assert!(do_protocol::validate_rel_path("../escape.rgba").is_err());
    assert!(do_protocol::validate_rel_path("/etc/passwd").is_err());
    #[cfg(windows)]
    assert!(do_protocol::validate_rel_path("C:/windows/system32/x").is_err());
}

// =======================================================================================
// real engine behaviour (needs the bundled native runtime)
// =======================================================================================

#[test]
fn probe_reaches_the_real_engines_and_reports_an_honest_registry() {
    if skip_without_bundle() {
        return;
    }
    let mut w = Worker::start_with_bundle();
    handshake(&mut w);
    w.send(1, Request::Probe);
    let registry_json = match w.recv_final(1) {
        Response::Capabilities { registry_json } => registry_json,
        Response::Error(e) => {
            let stderr = w.drain_stderr();
            panic!("probe failed: {e:?}\nworker stderr:\n{stderr}")
        }
        other => panic!("expected Capabilities, got {other:?}"),
    };
    let registry: do_types::capability::CapabilityRegistry =
        serde_json::from_str(&registry_json).expect("the registry is valid do-types JSON");

    assert!(
        !registry.engines.is_empty(),
        "the probe found no engines at all"
    );
    let available: Vec<&do_types::capability::EngineInfo> =
        registry.engines.iter().filter(|e| e.available).collect();
    assert!(
        !available.is_empty(),
        "every engine reported unavailable: {:?}",
        registry.engines
    );
    // Every engine that says it is available must also say *which* version, because the
    // report and the cache key both quote it. An available engine with no version is a
    // fabricated availability claim.
    for e in &available {
        assert!(
            !e.version.is_empty(),
            "{:?} claims to be available with no version",
            e.id
        );
    }
    // libvips is loaded from the bundle by absolute path, so it must be one of them.
    assert!(
        registry
            .engines
            .iter()
            .any(|e| e.available && format!("{:?}", e.id).to_lowercase().contains("vips")),
        "libvips did not load from {:?}: {:?}",
        native_bin_dir(),
        registry.engines
    );

    w.send(2, Request::Shutdown);
    assert!(matches!(w.recv_final(2), Response::Bye));
}

#[test]
fn inspect_describes_the_real_jpeg_fixture() {
    if skip_without_bundle() {
        return;
    }
    let fixture = repo_root()
        .join("fixtures")
        .join("generated")
        .join("photo_synthetic_q92_420.jpg");
    assert!(
        fixture.is_file(),
        "missing fixture {} — run the corpus generator",
        fixture.display()
    );

    let mut w = Worker::start_with_bundle();
    handshake(&mut w);
    w.send(
        1,
        Request::Inspect {
            path: fixture.display().to_string(),
        },
    );
    let info = match w.recv_final(1) {
        Response::Inspected(info) => info,
        Response::Error(e) => {
            let stderr = w.drain_stderr();
            panic!("inspect failed: {e:?}\nworker stderr:\n{stderr}")
        }
        other => panic!("expected Inspected, got {other:?}"),
    };

    assert_eq!(info.format, do_types::Format::Jpeg);
    assert_eq!((info.width, info.height), (1024, 768));
    assert_eq!(info.frames.len(), 1, "a still JPEG has exactly one frame");
    assert!(
        !info.file_digest.is_empty(),
        "the digest is what makes a cache key and a report identify this exact file"
    );
    assert_eq!(
        info.file_size,
        std::fs::metadata(&fixture).unwrap().len(),
        "the reported size is the file on disk, not a guess"
    );
    // The fixture is 4:2:0 by construction; the inspection must say so rather than
    // reporting the 4:4:4 default.
    let subsampling = format!("{:?}", info.chroma).to_lowercase();
    assert!(
        subsampling.contains("420") || subsampling.contains("yuv420"),
        "expected 4:2:0 chroma, got {:?}",
        info.chroma
    );

    w.send(2, Request::Shutdown);
    assert!(matches!(w.recv_final(2), Response::Bye));
}

#[test]
fn decode_writes_a_real_sample_buffer_inside_the_scratch_directory() {
    if skip_without_bundle() {
        return;
    }
    let fixture = repo_root()
        .join("fixtures")
        .join("generated")
        .join("photo_synthetic_q92_420.jpg");
    if !fixture.is_file() {
        eprintln!("SKIPPED: missing fixture {}", fixture.display());
        return;
    }

    let mut w = Worker::start_with_bundle();
    handshake(&mut w);
    w.send(
        1,
        Request::Decode {
            path: fixture.display().to_string(),
            frame: 0,
            max_edge: None,
        },
    );
    let frame = match w.recv_final(1) {
        Response::Decoded(f) => f,
        Response::Error(e) => {
            let stderr = w.drain_stderr();
            panic!("decode failed: {e:?}\nworker stderr:\n{stderr}")
        }
        other => panic!("expected Decoded, got {other:?}"),
    };

    assert_eq!(frame.index, 0);
    assert_eq!((frame.samples.width, frame.samples.height), (1024, 768));
    assert_eq!(frame.samples.handle, frame.artifact.rel_path);
    do_protocol::validate_rel_path(&frame.artifact.rel_path).expect("scratch-relative");

    // The bytes are really there, and really the size the descriptor claims.
    let path = w.scratch.path().join(&frame.artifact.rel_path);
    let on_disk = std::fs::metadata(&path)
        .expect("the buffer file exists")
        .len();
    assert_eq!(on_disk, frame.artifact.bytes);
    assert_eq!(
        on_disk,
        u64::from(frame.samples.stride) * u64::from(frame.samples.height),
        "stride x height must be the buffer length the page will read"
    );
    // …and the digest in the ref is of those bytes, not of something else.
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(
        blake3::hash(&bytes).to_hex().to_string(),
        frame.artifact.digest
    );
    // A source-referred buffer is never labelled as a display buffer.
    assert!(
        frame.samples.interpretation.starts_with("source-referred"),
        "{}",
        frame.samples.interpretation
    );

    w.send(2, Request::Shutdown);
    assert!(matches!(w.recv_final(2), Response::Bye));
}

#[test]
fn a_reduced_decode_produces_the_reduced_geometry_it_reports() {
    if skip_without_bundle() {
        return;
    }
    let fixture = repo_root()
        .join("fixtures")
        .join("generated")
        .join("photo_synthetic_q92_420.jpg");
    if !fixture.is_file() {
        eprintln!("SKIPPED: missing fixture {}", fixture.display());
        return;
    }

    let mut w = Worker::start_with_bundle();
    handshake(&mut w);
    w.send(
        1,
        Request::Decode {
            path: fixture.display().to_string(),
            frame: 0,
            max_edge: Some(256),
        },
    );
    let frame = match w.recv_final(1) {
        Response::Decoded(f) => f,
        Response::Error(e) => {
            let stderr = w.drain_stderr();
            panic!("reduced decode failed: {e:?}\nworker stderr:\n{stderr}")
        }
        other => panic!("expected Decoded, got {other:?}"),
    };
    assert_eq!(
        frame.samples.width.max(frame.samples.height),
        256,
        "the long edge must be exactly what was asked for: {}x{}",
        frame.samples.width,
        frame.samples.height
    );
    let path = w.scratch.path().join(&frame.artifact.rel_path);
    assert_eq!(
        std::fs::metadata(&path).unwrap().len(),
        u64::from(frame.samples.stride) * u64::from(frame.samples.height)
    );
}
