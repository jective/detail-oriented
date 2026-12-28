//! One managed `do-worker` process.
//!
//! Spawned with an exact executable path and an argument array — never a shell — as
//! required by the security posture in the brief. stdin/stdout carry the framed protocol;
//! stderr is drained into a bounded ring buffer so a chatty or wedged worker cannot fill
//! memory and so a crash report can quote the last few lines.
//!
//! Two helper threads per process:
//!
//! * **reader** — `read_frame` on stdout into a channel. This is what makes per-request
//!   deadlines possible at all: `std::io` has no read timeout on a pipe, so the timeout
//!   lives in `Receiver::recv_timeout` instead.
//! * **stderr** — line reader into the ring buffer.
//!
//! Lifetime rules:
//!
//! * A request that exceeds `max_worker_seconds` kills the process and returns
//!   `WorkerCrashed`. So does an unexpected EOF or a non-zero exit.
//! * A cancelled request first gets a cooperative `Cancel` frame; if the worker has not
//!   answered within [`CANCEL_GRACE`] it is killed. Either way the caller gets
//!   `ErrorCode::Canceled` — the distinction is only in the log and in whether the process
//!   survives to serve the next request.
//! * Dropping a handle kills the process. There is no "detach": the app owns the scratch
//!   directory and must know that nothing is still writing into it.

use crate::concurrency::ConcurrencyPlan;
use do_protocol::{read_frame, write_frame, Frame, Request, RequestFrame, Response, ResponseFrame};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::job::{Progress, Stage};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a cancelled request may take to acknowledge before the process is killed.
pub const CANCEL_GRACE: Duration = Duration::from_secs(5);

/// How long to wait for the `Hello` handshake.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);

/// Polling slice used while waiting, so cancellation is noticed promptly.
const POLL: Duration = Duration::from_millis(50);

/// Lines of worker stderr kept per process.
pub const STDERR_RING_LINES: usize = 200;

/// Maximum characters kept per stderr line.
pub const STDERR_LINE_CHARS: usize = 500;

/// Bounded ring buffer of worker stderr lines.
#[derive(Debug, Default)]
pub struct StderrRing {
    lines: VecDeque<String>,
    dropped: u64,
}

impl StderrRing {
    /// Append a line, trimming it and evicting the oldest if the ring is full.
    pub fn push(&mut self, line: &str) {
        let mut s: String = line.chars().take(STDERR_LINE_CHARS).collect();
        if line.chars().count() > STDERR_LINE_CHARS {
            s.push('…');
        }
        self.lines.push_back(s);
        while self.lines.len() > STDERR_RING_LINES {
            self.lines.pop_front();
            self.dropped += 1;
        }
    }

    /// The last `n` lines, oldest first, as one string.
    pub fn tail(&self, n: usize) -> String {
        let skip = self.lines.len().saturating_sub(n);
        let mut out = String::new();
        if self.dropped > 0 {
            out.push_str(&format!("[{} earlier line(s) dropped]\n", self.dropped));
        }
        for l in self.lines.iter().skip(skip) {
            out.push_str(l);
            out.push('\n');
        }
        out
    }

    /// Number of lines currently held.
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    /// True if nothing has been logged.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

/// What to spawn and how.
#[derive(Debug, Clone)]
pub struct WorkerSpec {
    /// Exact path of the worker executable (resolved by the app; see `src-tauri/paths.rs`).
    pub exe: PathBuf,
    /// Session scratch directory, passed as `--scratch`.
    pub scratch_dir: PathBuf,
    /// Bundled native directory, passed as `--native`.
    pub native_dir: PathBuf,
    /// Codec threads for this worker (`--vips-concurrency` and `VIPS_CONCURRENCY`).
    pub codec_threads: usize,
    /// Soft memory budget advertised to the worker through `DO_WORKER_MEMORY_BUDGET`.
    pub memory_budget: u64,
    /// Per-request wall-clock limit.
    pub request_timeout: Duration,
    /// Extra environment variables set on the child, in addition to the inherited ones.
    ///
    /// Configuration reaches a worker **through this list**, never by mutating the parent's
    /// own environment: `std::env::set_var` is process-global and racy, and the app has UI
    /// threads running concurrently with spawns. Tests rely on the same property to run in
    /// parallel without poisoning each other's children.
    pub extra_env: Vec<(String, String)>,
}

impl WorkerSpec {
    /// Build a spec from a plan.
    pub fn new(
        exe: PathBuf,
        scratch_dir: PathBuf,
        native_dir: PathBuf,
        plan: &ConcurrencyPlan,
        max_worker_seconds: u32,
    ) -> Self {
        Self {
            exe,
            scratch_dir,
            native_dir,
            codec_threads: plan.codec_threads_per_worker,
            memory_budget: plan.worker_memory_budget,
            request_timeout: Duration::from_secs(max_worker_seconds.max(1) as u64),
            extra_env: Vec::new(),
        }
    }

    /// Set the extra environment handed to every child spawned from this spec.
    pub fn with_env(mut self, env: Vec<(String, String)>) -> Self {
        self.extra_env = env;
        self
    }

    /// The argument array, exactly as passed to the process.
    pub fn args(&self) -> Vec<String> {
        vec![
            "--scratch".into(),
            self.scratch_dir.display().to_string(),
            "--native".into(),
            self.native_dir.display().to_string(),
            "--vips-concurrency".into(),
            self.codec_threads.to_string(),
        ]
    }
}

/// What the reader thread hands back.
///
/// `Frame` is boxed because a `ResponseFrame` carries a whole `PreviewResult` or
/// `ImageInfo` — several hundred bytes — and every `Ended`/`Hello` sent through the
/// channel would otherwise be padded to that size. The channel sees one message per
/// progress update, so the padding is not free.
enum FromWorker {
    /// The worker's handshake frame.
    Hello(do_protocol::Hello),
    /// A response envelope.
    Frame(Box<ResponseFrame>),
    /// stdout reached EOF or produced an unreadable frame; the process is finished.
    Ended(Option<DoError>),
}

/// A live worker process.
pub struct WorkerHandle {
    child: Child,
    stdin: BufWriter<ChildStdin>,
    rx: Receiver<FromWorker>,
    stderr: Arc<Mutex<StderrRing>>,
    identity: String,
    pid: u32,
    spec: WorkerSpec,
    /// Set once the process has been killed or has exited; the pool respawns then.
    dead: bool,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

impl WorkerHandle {
    /// Spawn and handshake. Fails with `WorkerCrashed` if the process cannot start or does
    /// not answer with a compatible [`do_protocol::Hello`].
    pub fn spawn(spec: WorkerSpec) -> DoResult<Self> {
        if !spec.exe.is_file() {
            return Err(DoError::new(
                ErrorCode::WorkerCrashed,
                "The image worker was not found in this installation",
            )
            .with_detail(format!("missing worker executable: {}", spec.exe.display()))
            .with_suggestion("Reinstall the application."));
        }
        std::fs::create_dir_all(&spec.scratch_dir)?;

        let mut cmd = Command::new(&spec.exe);
        cmd.args(spec.args())
            .env("VIPS_CONCURRENCY", spec.codec_threads.to_string())
            .env("DO_WORKER_MEMORY_BUDGET", spec.memory_budget.to_string())
            .envs(spec.extra_env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            // CREATE_NO_WINDOW: `do-worker` is a console program, so without this every
            // pool process opens a console window over the app. The framed protocol is
            // unaffected — the pipes above are inherited either way, and stderr still
            // reaches the ring buffer — so the worker stays runnable from a terminal.
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }

        let mut child = cmd.spawn().map_err(|e| {
            DoError::new(
                ErrorCode::WorkerCrashed,
                "The image worker could not be started",
            )
            .with_detail(format!("spawn {}: {e}", spec.exe.display()))
        })?;

        let pid = child.id();
        let stdin = BufWriter::new(child.stdin.take().expect("piped stdin"));
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr_pipe = child.stderr.take().expect("piped stderr");

        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name(format!("do-worker-{pid}-out"))
            .spawn(move || {
                let mut r = BufReader::new(stdout);
                loop {
                    match read_frame(&mut r) {
                        Ok(Some(Frame::Response(rf))) => {
                            if tx.send(FromWorker::Frame(Box::new(rf))).is_err() {
                                return;
                            }
                        }
                        Ok(Some(Frame::Hello(h))) => {
                            if tx.send(FromWorker::Hello(h)).is_err() {
                                return;
                            }
                        }
                        Ok(Some(Frame::Request(_))) => { /* a worker never sends requests */ }
                        Ok(None) => {
                            let _ = tx.send(FromWorker::Ended(None));
                            return;
                        }
                        Err(e) => {
                            let _ = tx.send(FromWorker::Ended(Some(e)));
                            return;
                        }
                    }
                }
            })
            .map_err(|e| DoError::internal(format!("cannot spawn worker reader thread: {e}")))?;

        let stderr = Arc::new(Mutex::new(StderrRing::default()));
        let stderr_for_thread = stderr.clone();
        std::thread::Builder::new()
            .name(format!("do-worker-{pid}-err"))
            .spawn(move || {
                let r = BufReader::new(stderr_pipe);
                for line in r.lines() {
                    match line {
                        Ok(l) => lock(&stderr_for_thread).push(&l),
                        Err(_) => break,
                    }
                }
            })
            .map_err(|e| DoError::internal(format!("cannot spawn worker stderr thread: {e}")))?;

        let mut handle = Self {
            child,
            stdin,
            rx,
            stderr,
            identity: String::new(),
            pid,
            spec,
            dead: false,
        };
        handle.handshake()?;
        Ok(handle)
    }

    fn handshake(&mut self) -> DoResult<()> {
        // The app announces itself first, so a version mismatch is detected from both
        // sides (the worker exits with a ProtocolError if we disagree).
        let hello = Frame::Hello(do_protocol::Hello {
            protocol_version: do_protocol::PROTOCOL_VERSION,
            identity: format!("detail-oriented {}", env!("CARGO_PKG_VERSION")),
            pid: std::process::id(),
        });
        write_frame(&mut self.stdin, &hello)?;
        self.stdin.flush()?;

        match self.rx.recv_timeout(HANDSHAKE_TIMEOUT) {
            Ok(FromWorker::Hello(h)) => {
                if h.protocol_version != do_protocol::PROTOCOL_VERSION {
                    self.kill();
                    return Err(DoError::new(
                        ErrorCode::ProtocolError,
                        "The image worker speaks a different protocol version",
                    )
                    .with_detail(format!(
                        "worker {} vs app {}",
                        h.protocol_version,
                        do_protocol::PROTOCOL_VERSION
                    ))
                    .with_suggestion("Reinstall the application so all parts match."));
                }
                self.identity = h.identity;
                self.pid = h.pid;
                Ok(())
            }
            Ok(FromWorker::Frame(_)) => {
                self.kill();
                Err(DoError::new(
                    ErrorCode::ProtocolError,
                    "The image worker did not begin with a handshake",
                ))
            }
            Ok(FromWorker::Ended(e)) => {
                let _ = self.child.wait();
                self.dead = true;
                Err(self.crash_error("exited during the handshake", e))
            }
            Err(RecvTimeoutError::Timeout) => {
                self.kill();
                Err(DoError::new(
                    ErrorCode::WorkerCrashed,
                    "The image worker did not respond when it started",
                )
                .with_detail(format!(
                    "no Hello within {:?}; stderr:\n{}",
                    HANDSHAKE_TIMEOUT,
                    self.stderr_tail(20)
                )))
            }
            Err(RecvTimeoutError::Disconnected) => {
                self.dead = true;
                Err(self.crash_error("closed its output during the handshake", None))
            }
        }
    }

    /// Identity string reported by the worker (`do-worker 0.1.0 x86_64 windows`).
    pub fn identity(&self) -> &str {
        &self.identity
    }

    /// Worker process id.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Spec this worker was spawned from.
    pub fn spec(&self) -> &WorkerSpec {
        &self.spec
    }

    /// True if the process is known to be gone; the pool respawns such workers.
    pub fn is_dead(&self) -> bool {
        self.dead
    }

    /// Last `n` lines of worker stderr.
    pub fn stderr_tail(&self, n: usize) -> String {
        lock(&self.stderr).tail(n)
    }

    fn crash_error(&self, what: &str, cause: Option<DoError>) -> DoError {
        let mut detail = format!("worker pid {} {what}", self.pid);
        if let Some(c) = cause {
            detail.push_str(&format!("\ncause: {c}"));
        }
        let tail = self.stderr_tail(20);
        if !tail.trim().is_empty() {
            detail.push_str("\nworker stderr:\n");
            detail.push_str(&tail);
        }
        DoError::new(
            ErrorCode::WorkerCrashed,
            "The image worker stopped unexpectedly; the file was not changed",
        )
        .with_detail(detail)
        .with_suggestion("The remaining items continue in a fresh worker.")
    }

    /// Kill the process and mark this handle dead. Idempotent.
    pub fn kill(&mut self) {
        if !self.dead {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.dead = true;
        }
    }

    /// Ask for a clean exit, waiting briefly for `Bye`.
    pub fn shutdown(&mut self, request_id: u64) {
        if self.dead {
            return;
        }
        let framed = Frame::Request(RequestFrame {
            request_id,
            request: Request::Shutdown,
        });
        if write_frame(&mut self.stdin, &framed).is_ok() && self.stdin.flush().is_ok() {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                match self.rx.recv_timeout(POLL) {
                    Ok(FromWorker::Frame(rf)) if matches!(rf.response, Response::Bye) => break,
                    Ok(FromWorker::Ended(_)) => break,
                    Ok(_) => continue,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        }
        self.kill();
    }

    /// Execute one request, reporting progress and honouring cancellation and the deadline.
    ///
    /// Returns the worker's terminal response. Progress frames are delivered to
    /// `on_progress` and never returned. `cancel` is polled every [`POLL`]; when it is
    /// set, a cooperative `Cancel` frame goes out and the worker gets [`CANCEL_GRACE`] to
    /// acknowledge before it is killed.
    pub fn request(
        &mut self,
        request_id: u64,
        request: Request,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(Stage, Progress, Option<String>),
    ) -> DoResult<Response> {
        if self.dead {
            return Err(self.crash_error("was already gone when a request was submitted", None));
        }
        if cancel.load(Ordering::SeqCst) {
            return Err(DoError::canceled());
        }

        let framed = Frame::Request(RequestFrame {
            request_id,
            request,
        });
        let sent = write_frame(&mut self.stdin, &framed)
            .and_then(|()| self.stdin.flush().map_err(DoError::from));
        if let Err(e) = sent {
            self.kill();
            return Err(self.crash_error("closed its input", Some(e)));
        }

        let deadline = Instant::now() + self.spec.request_timeout;
        let mut cancel_sent_at: Option<Instant> = None;

        loop {
            // ---- cancellation ---------------------------------------------------------
            if cancel.load(Ordering::SeqCst) && cancel_sent_at.is_none() {
                // The envelope id of a control frame is irrelevant to the worker (it acts
                // on `Cancel { request_id }`); reusing the target id keeps logs readable.
                let f = Frame::Request(RequestFrame {
                    request_id,
                    request: Request::Cancel { request_id },
                });
                let _ = write_frame(&mut self.stdin, &f);
                let _ = self.stdin.flush();
                cancel_sent_at = Some(Instant::now());
                tracing::debug!(request_id, pid = self.pid, "cooperative cancel sent");
            }
            if let Some(sent) = cancel_sent_at {
                if sent.elapsed() > CANCEL_GRACE {
                    tracing::warn!(
                        request_id,
                        pid = self.pid,
                        "worker did not acknowledge cancellation; terminating it"
                    );
                    self.kill();
                    return Err(DoError::canceled()
                        .with_detail("worker terminated after the cancellation grace period"));
                }
            }

            // ---- deadline -------------------------------------------------------------
            if Instant::now() >= deadline {
                tracing::warn!(
                    request_id,
                    pid = self.pid,
                    timeout_s = self.spec.request_timeout.as_secs(),
                    "request exceeded its time limit; terminating the worker"
                );
                let tail = self.stderr_tail(20);
                self.kill();
                return Err(DoError::new(
                    ErrorCode::WorkerCrashed,
                    format!(
                        "This image took longer than {} seconds and was stopped; the file was \
                         not changed",
                        self.spec.request_timeout.as_secs()
                    ),
                )
                .with_detail(format!(
                    "request {request_id} timed out; worker pid {} terminated\nworker stderr:\n{tail}",
                    self.pid
                ))
                .with_suggestion(
                    "Raise the per-image time limit in Preferences, or reduce the image size.",
                ));
            }

            // ---- wait -----------------------------------------------------------------
            match self.rx.recv_timeout(POLL) {
                Ok(FromWorker::Frame(rf)) => {
                    if rf.request_id != request_id {
                        // A superseded request's late frame. Dropping it here is what makes
                        // stale-result suppression work at the pool level too.
                        tracing::debug!(
                            got = rf.request_id,
                            want = request_id,
                            "dropping a stale worker frame"
                        );
                        continue;
                    }
                    match rf.response {
                        Response::Progress {
                            stage,
                            progress,
                            message,
                        } => on_progress(stage, progress, message),
                        Response::Canceled => return Err(DoError::canceled()),
                        other => return Ok(other),
                    }
                }
                Ok(FromWorker::Hello(_)) => continue,
                Err(RecvTimeoutError::Timeout) => continue,
                Ok(FromWorker::Ended(cause)) => return Err(self.note_death(cause)),
                Err(RecvTimeoutError::Disconnected) => return Err(self.note_death(None)),
            }
        }
    }

    /// Reap the process and build the crash error describing how it ended.
    fn note_death(&mut self, cause: Option<DoError>) -> DoError {
        let status = self.child.wait().ok();
        self.dead = true;
        let what = match status {
            Some(s) => format!("exited with {s}"),
            None => "closed its output".to_string(),
        };
        self.crash_error(&what, cause)
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Resolve the worker executable next to a given directory, honouring the
/// `externalBin`/sidecar naming Tauri produces.
///
/// In a development tree the sidecar is `do-worker-<target-triple>.exe`; in an installed
/// bundle Tauri strips the triple and the file sits next to the app as `do-worker.exe`.
/// Both are checked, plus the plain `target/<profile>` build output, so `cargo run` works
/// without staging.
pub fn find_worker_exe(dirs: &[PathBuf], target_triple: Option<&str>) -> Option<PathBuf> {
    let exe_suffix = std::env::consts::EXE_SUFFIX;
    let mut names = Vec::new();
    if let Some(t) = target_triple {
        names.push(format!("do-worker-{t}{exe_suffix}"));
    }
    names.push(format!("do-worker{exe_suffix}"));
    for dir in dirs {
        for name in &names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// True if `path` looks like a worker executable this build can spawn.
pub fn is_worker_exe(path: &Path) -> bool {
    path.is_file()
        && path
            .file_name()
            .map(|n| n.to_string_lossy().starts_with("do-worker"))
            .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stderr_ring_is_bounded_and_reports_what_it_dropped() {
        let mut r = StderrRing::default();
        assert!(r.is_empty());
        for i in 0..(STDERR_RING_LINES + 25) {
            r.push(&format!("line {i}"));
        }
        assert_eq!(r.len(), STDERR_RING_LINES);
        let tail = r.tail(3);
        assert!(tail.starts_with("[25 earlier line(s) dropped]"), "{tail}");
        assert!(tail.contains(&format!("line {}", STDERR_RING_LINES + 24)));
        assert!(!tail.contains("line 0\n"));
    }

    #[test]
    fn stderr_ring_truncates_very_long_lines() {
        let mut r = StderrRing::default();
        r.push(&"x".repeat(STDERR_LINE_CHARS * 3));
        let tail = r.tail(1);
        assert!(
            tail.chars().count() <= STDERR_LINE_CHARS + 3,
            "{}",
            tail.len()
        );
        assert!(tail.contains('…'));
    }

    #[test]
    fn spec_builds_the_exact_argument_array() {
        let plan = crate::concurrency::plan_for(
            8,
            16 * 1024 * 1024 * 1024,
            &do_types::capability::ResourceLimits::default(),
            None,
        );
        let spec = WorkerSpec::new(
            PathBuf::from("/x/do-worker"),
            PathBuf::from("/scratch"),
            PathBuf::from("/native"),
            &plan,
            42,
        );
        let args = spec.args();
        assert_eq!(args[0], "--scratch");
        assert_eq!(args[2], "--native");
        assert_eq!(args[4], "--vips-concurrency");
        assert_eq!(args[5], plan.codec_threads_per_worker.to_string());
        assert_eq!(spec.request_timeout, Duration::from_secs(42));
        // No shell, no concatenation: six separate arguments.
        assert_eq!(args.len(), 6);
    }

    #[test]
    fn a_missing_executable_is_reported_before_anything_is_spawned() {
        let plan = crate::concurrency::plan_for(
            1,
            0,
            &do_types::capability::ResourceLimits::default(),
            None,
        );
        let spec = WorkerSpec::new(
            PathBuf::from("does-not-exist-do-worker"),
            std::env::temp_dir().join("do-scheduler-test-scratch"),
            PathBuf::from("native"),
            &plan,
            5,
        );
        let e = WorkerHandle::spawn(spec)
            .err()
            .expect("spawn of a missing executable must fail");
        assert_eq!(e.code, ErrorCode::WorkerCrashed);
        assert!(e.message.contains("not found"));
    }

    #[test]
    fn worker_executable_lookup_prefers_the_triple_then_the_plain_name() {
        let d = tempfile::tempdir().unwrap();
        let suffix = std::env::consts::EXE_SUFFIX;
        let plain = d.path().join(format!("do-worker{suffix}"));
        std::fs::write(&plain, b"x").unwrap();
        assert_eq!(
            find_worker_exe(&[d.path().to_path_buf()], Some("triple")),
            Some(plain.clone())
        );

        let triple = d.path().join(format!("do-worker-triple{suffix}"));
        std::fs::write(&triple, b"x").unwrap();
        assert_eq!(
            find_worker_exe(&[d.path().to_path_buf()], Some("triple")),
            Some(triple.clone())
        );
        assert!(is_worker_exe(&triple));
        assert!(!is_worker_exe(&d.path().join("nope")));
        assert_eq!(find_worker_exe(&[], Some("triple")), None);
    }
}
