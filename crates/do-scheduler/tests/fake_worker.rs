//! `fake_worker` — a real child process that speaks the `do-protocol` frame protocol.
//!
//! Built as a cargo **example** (`--example fake_worker`) and spawned by
//! `tests/scheduler_integration.rs`. It is a test double, named `Fake*` per the workspace
//! conventions, and it is never part of the shipped application.
//!
//! Using a real process rather than an in-process fake is deliberate: the behaviour under
//! test is *process* behaviour — handshake over pipes, request/response correlation,
//! deadlines, `kill` on a wedged child, stderr capture, respawn. An in-process double
//! would test none of it.
//!
//! Everything it does is controlled by environment variables so one binary covers every
//! scenario:
//!
//! | variable | effect |
//! |---|---|
//! | `FAKE_HELLO=none` | never send the handshake (exercises the handshake timeout) |
//! | `FAKE_PROTOCOL=<n>` | announce protocol version `n` (exercises version mismatch) |
//! | `FAKE_SIZE_RATIO=<f>` | artifact bytes = `source bytes × f` (default `0.5`) |
//! | `FAKE_EXPORT_DELAY_MS=<n>` | sleep `n` ms inside an export, polling for cancel |
//! | `FAKE_PROGRESS=1` | emit two `Progress` frames per export |
//! | `FAKE_EXTRA=<n>` | also produce `n` extra artifacts |
//! | `FAKE_FAIL_CONTAINS=<s,…>` | fail exports whose source path contains any of these |
//! | `FAKE_CRASH_CONTAINS=<s,…>` | `exit(101)` mid-export for these paths |
//! | `FAKE_CRASH_ONCE=<path>` | crash on the first export ever, then create that marker |
//! | `FAKE_HANG_CONTAINS=<s,…>` | sleep forever for these paths (exercises the deadline) |
//! | `FAKE_IGNORE_CANCEL=1` | never acknowledge a cancel (exercises the kill-after-grace) |
//! | `FAKE_STDERR_LINES=<n>` | print `n` lines to stderr on startup |
//! | `FAKE_METADATA_DROP=<field,…>` | report each field as a dropped EXIF `MetadataChange` |

use do_protocol::{
    read_frame, write_frame, ArtifactRef, Frame, Hello, Request, RequestFrame, Response,
    ResponseFrame, PROTOCOL_VERSION,
};
use do_types::error::{DoError, ErrorCode};
use do_types::job::{Progress, Stage, Verification};
use do_types::settings::ChangeSummary;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

fn env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

fn env_list(key: &str) -> Vec<String> {
    env(key)
        .map(|v| v.split(',').map(|s| s.trim().to_string()).collect())
        .unwrap_or_default()
}

fn matches_any(path: &str, needles: &[String]) -> bool {
    needles.iter().any(|n| !n.is_empty() && path.contains(n))
}

struct Out {
    inner: Mutex<std::io::Stdout>,
    seq: AtomicU64,
}

impl Out {
    fn send(&self, request_id: u64, response: Response) {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst);
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let _ = write_frame(
            &mut *g,
            &Frame::Response(ResponseFrame {
                request_id,
                seq,
                response,
            }),
        );
    }
}

fn main() {
    let mut scratch = PathBuf::new();
    let mut native = PathBuf::new();
    let mut concurrency = String::from("unset");
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--scratch" => {
                i += 1;
                scratch = PathBuf::from(argv.get(i).cloned().unwrap_or_default());
            }
            "--native" => {
                i += 1;
                native = PathBuf::from(argv.get(i).cloned().unwrap_or_default());
            }
            "--vips-concurrency" => {
                i += 1;
                concurrency = argv.get(i).cloned().unwrap_or_default();
            }
            other => {
                eprintln!("fake_worker: unknown argument {other:?}");
                std::process::exit(64);
            }
        }
        i += 1;
    }
    if scratch.as_os_str().is_empty() || native.as_os_str().is_empty() {
        eprintln!("fake_worker: --scratch and --native are required");
        std::process::exit(64);
    }
    std::fs::create_dir_all(&scratch).expect("create scratch");
    eprintln!(
        "fake_worker up: scratch={} native={} vips_concurrency={} env_VIPS_CONCURRENCY={}",
        scratch.display(),
        native.display(),
        concurrency,
        std::env::var("VIPS_CONCURRENCY").unwrap_or_else(|_| "unset".into())
    );
    if let Some(n) = env("FAKE_STDERR_LINES").and_then(|v| v.parse::<usize>().ok()) {
        for k in 0..n {
            eprintln!("fake noise line {k}");
        }
    }

    let out = Arc::new(Out {
        inner: Mutex::new(std::io::stdout()),
        seq: AtomicU64::new(0),
    });

    if env("FAKE_HELLO").as_deref() != Some("none") {
        let version = env("FAKE_PROTOCOL")
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(PROTOCOL_VERSION);
        let mut g = out.inner.lock().unwrap();
        write_frame(
            &mut *g,
            &Frame::Hello(Hello {
                protocol_version: version,
                identity: format!("fake_worker {} test", env!("CARGO_PKG_VERSION")),
                pid: std::process::id(),
            }),
        )
        .expect("write hello");
    }

    // Reader thread: `Cancel` frames must be noticed while an export is running.
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let cancel_target = Arc::new(AtomicU64::new(0));
    let (tx, rx) = mpsc::channel::<RequestFrame>();
    {
        let cancel_flag = cancel_flag.clone();
        let cancel_target = cancel_target.clone();
        std::thread::spawn(move || {
            let mut stdin = std::io::stdin().lock();
            loop {
                match read_frame(&mut stdin) {
                    Ok(Some(Frame::Request(rf))) => {
                        if let Request::Cancel { request_id } = rf.request {
                            cancel_target.store(request_id, Ordering::SeqCst);
                            cancel_flag.store(true, Ordering::SeqCst);
                            continue;
                        }
                        if tx.send(rf).is_err() {
                            return;
                        }
                    }
                    Ok(Some(_)) => continue,
                    Ok(None) | Err(_) => return,
                }
            }
        });
    }

    let size_ratio: f64 = env("FAKE_SIZE_RATIO")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.5);
    let delay_ms: u64 = env("FAKE_EXPORT_DELAY_MS")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let extra_count: usize = env("FAKE_EXTRA").and_then(|v| v.parse().ok()).unwrap_or(0);
    let fail_on = env_list("FAKE_FAIL_CONTAINS");
    let crash_on = env_list("FAKE_CRASH_CONTAINS");
    let hang_on = env_list("FAKE_HANG_CONTAINS");
    let ignore_cancel = env("FAKE_IGNORE_CANCEL").is_some();
    let emit_progress = env("FAKE_PROGRESS").is_some();
    let crash_once_marker = env("FAKE_CRASH_ONCE").map(PathBuf::from);
    let metadata_drops: Vec<do_types::metadata::MetadataChange> = env_list("FAKE_METADATA_DROP")
        .into_iter()
        .map(|field| do_types::metadata::MetadataChange {
            block: "EXIF".to_string(),
            field,
            action: do_types::metadata::MetadataAction::Dropped,
            reason: "fake_worker was told to drop it".to_string(),
        })
        .collect();

    let mut counter = 0u64;
    while let Ok(RequestFrame {
        request_id,
        request,
    }) = rx.recv()
    {
        cancel_flag.store(false, Ordering::SeqCst);
        counter += 1;
        match request {
            Request::Shutdown => {
                out.send(request_id, Response::Bye);
                return;
            }
            Request::Probe => {
                out.send(
                    request_id,
                    Response::Capabilities {
                        registry_json: "{\"fake\":true}".to_string(),
                    },
                );
            }
            Request::Export { path, settings, .. } => {
                if matches_any(&path, &hang_on) {
                    // Never answer. The scheduler's deadline must kill us.
                    loop {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                }
                if let Some(marker) = &crash_once_marker {
                    if !marker.exists() {
                        let _ = std::fs::write(marker, b"crashed once");
                        eprintln!("fake_worker: crashing once on request {request_id}");
                        std::process::exit(101);
                    }
                }
                if matches_any(&path, &crash_on) {
                    eprintln!("fake_worker: crashing on {path}");
                    std::process::exit(101);
                }
                if matches_any(&path, &fail_on) {
                    out.send(
                        request_id,
                        Response::Error(
                            DoError::new(ErrorCode::MalformedInput, "fake decode failure")
                                .with_detail(path),
                        ),
                    );
                    continue;
                }

                if emit_progress {
                    for (stage, frac) in [(Stage::Decoding, 0.25f32), (Stage::Encoding, 0.75)] {
                        out.send(
                            request_id,
                            Response::Progress {
                                stage,
                                progress: Progress::Fraction { value: frac },
                                message: None,
                            },
                        );
                    }
                }

                if delay_ms > 0 {
                    let deadline = Instant::now() + Duration::from_millis(delay_ms);
                    while Instant::now() < deadline {
                        if !ignore_cancel
                            && cancel_flag.load(Ordering::SeqCst)
                            && cancel_target.load(Ordering::SeqCst) == request_id
                        {
                            out.send(request_id, Response::Canceled);
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    if !ignore_cancel
                        && cancel_flag.load(Ordering::SeqCst)
                        && cancel_target.load(Ordering::SeqCst) == request_id
                    {
                        continue;
                    }
                }

                let source_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                let bytes = ((source_bytes as f64 * size_ratio).round() as u64).max(1);
                let rel = format!("fake-{request_id}-{counter}.bin");
                let artifact = write_artifact(&scratch, &rel, bytes);

                // Frame indices, matching `do_pipeline::export`: frame 0 is the primary
                // artifact, so the extras are frames 1..=extra_count. Emitting 0-based
                // positions here instead would make the double disagree with the real
                // pipeline about which planned name each output belongs to.
                let mut extra = Vec::new();
                for n in 1..=extra_count {
                    let rel = format!("fake-{request_id}-{counter}-extra{n}.bin");
                    extra.push((n as u32, write_artifact(&scratch, &rel, bytes.max(1))));
                }

                out.send(
                    request_id,
                    Response::Exported {
                        artifact,
                        cache_key: format!("fake-cache-{request_id}"),
                        verification: Verification::Reopened {
                            decoder: do_types::EngineId::Builtin,
                        },
                        changes: ChangeSummary {
                            effective_contract: settings.contract,
                            ..ChangeSummary::default()
                        },
                        engines: vec![(do_types::EngineId::Builtin, "fake 1.0".to_string())],
                        extra,
                        metadata_changes: metadata_drops.clone(),
                        sidecar: None,
                    },
                );
            }
            other => {
                out.send(
                    request_id,
                    Response::Error(
                        DoError::new(
                            ErrorCode::UnsupportedByEngine,
                            "fake_worker only implements Probe, Export and Shutdown",
                        )
                        .with_detail(format!("{other:?}")),
                    ),
                );
            }
        }
    }
}

fn write_artifact(scratch: &std::path::Path, rel: &str, bytes: u64) -> ArtifactRef {
    let path = scratch.join(rel);
    let data: Vec<u8> = (0..bytes).map(|i| (i % 251) as u8).collect();
    let mut f = std::fs::File::create(&path).expect("create artifact");
    f.write_all(&data).expect("write artifact");
    f.sync_all().ok();
    ArtifactRef {
        rel_path: rel.to_string(),
        bytes,
        digest: blake3::hash(&data).to_hex().to_string(),
    }
}
