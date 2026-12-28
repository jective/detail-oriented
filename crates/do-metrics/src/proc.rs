//! Managed invocation of the two libjxl reference metric tools.
//!
//! # Why this is not `do_codecs::helper`
//!
//! `do-codecs` has an equivalent runner, and for most of this project's history the natural
//! thing would have been to call it. It is deliberately not used here:
//!
//! * A metric is not a codec. Running `ssimulacra2.exe` needs a path, an argument array and
//!   a timeout — nothing from the codec stack. Depending on `do-codecs` to get that would
//!   drag MozJPEG, libwebp, libjxl, resvg, imagequant and the whole `image` tree into every
//!   build and test of this crate.
//! * `do-metrics` must be buildable and testable on its own. It is (see ADR 0007); with a
//!   `do-codecs` dependency it would not be, because that crate is still under
//!   construction.
//!
//! The consequence is two implementations of "spawn a console tool safely" in the tree.
//! That duplication is recorded in `docs/dev/handoffs.md` § F with a proposal to fold both
//! into one small crate; until then, the semantics here are deliberately identical to
//! `do_codecs::helper` — **same error codes for the same situations** — so behaviour does
//! not depend on which runner a caller reached.
//!
//! # Rules (ADR 0001, engineering rules)
//!
//! * Exact executable path plus an argument array. Never a shell, never a command string,
//!   so no path or filename can be reinterpreted as syntax.
//! * `stdin` is closed. `stdout` and `stderr` are captured on their own threads so a chatty
//!   tool cannot deadlock against a full pipe buffer, and both are bounded.
//! * A missing executable is [`ErrorCode::UnsupportedByEngine`] naming the path searched, so
//!   a build without the metric tools reports a gate instead of crashing.
//! * A non-zero exit is [`ErrorCode::HelperFailed`] with an stderr excerpt in `detail`.
//! * Timeout and cancellation both **kill** the child and reap it, and the error says which
//!   happened.

use do_types::error::{DoError, DoResult, ErrorCode};
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Maximum bytes of stderr retained per invocation. The **head** is kept, so the first
/// error line survives a tool that then floods the pipe.
pub const STDERR_LIMIT: usize = 16 * 1024;
/// Maximum bytes of stdout retained per invocation. The metric tools print a handful of
/// numbers; this is generous enough for a usage dump too.
pub const STDOUT_LIMIT: usize = 256 * 1024;
/// How often cancellation and the deadline are polled while a child runs.
pub const POLL_INTERVAL: Duration = Duration::from_millis(20);
/// Bytes of stderr quoted into a `DoError`'s `detail`.
pub const EXCERPT_LIMIT: usize = 2048;

/// Locate a tool by stem inside the native bundle's `bin/` directory.
///
/// The stem is the plain name (`"ssimulacra2"`); the platform executable suffix is appended
/// here so callers never spell `.exe`.
pub fn tool_path(native_bin_dir: &Path, stem: &str) -> PathBuf {
    let mut name = String::from(stem);
    if !std::env::consts::EXE_SUFFIX.is_empty() {
        name.push_str(std::env::consts::EXE_SUFFIX);
    }
    native_bin_dir.join(name)
}

/// Locate a tool and confirm it is present.
pub fn require_tool(native_bin_dir: &Path, stem: &str) -> DoResult<PathBuf> {
    let p = tool_path(native_bin_dir, stem);
    if p.is_file() {
        Ok(p)
    } else {
        Err(DoError::new(
            ErrorCode::UnsupportedByEngine,
            format!("the '{stem}' measurement tool is not present in this installation"),
        )
        .with_detail(format!("looked for {}", p.display()))
        .with_suggestion(
            "Reinstall, or run scripts/fetch-native.ps1 to restore the native bundle \
             (see docs/dev/native-deps.md).",
        ))
    }
}

/// One tool invocation.
pub struct Invocation<'a> {
    exe: PathBuf,
    args: Vec<OsString>,
    timeout: Duration,
    cancel: &'a dyn Fn() -> bool,
}

/// Captured result of a run that exited zero.
#[derive(Debug, Clone)]
pub struct Output {
    /// Captured stdout, truncated at [`STDOUT_LIMIT`].
    pub stdout: Vec<u8>,
    /// Captured stderr, truncated at [`STDERR_LIMIT`].
    pub stderr: Vec<u8>,
    /// Wall-clock duration of the run.
    pub duration: Duration,
}

impl Output {
    /// stdout as lossy UTF-8.
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
    /// stderr as lossy UTF-8.
    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
    /// First non-empty line of stdout, else of stderr. Version banners land on either.
    pub fn first_line(&self) -> String {
        let pick = |s: &str| {
            s.lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(str::to_owned)
        };
        pick(&self.stdout_text())
            .or_else(|| pick(&self.stderr_text()))
            .unwrap_or_default()
    }
}

impl<'a> Invocation<'a> {
    /// Start building an invocation of `exe`, with a default two-minute limit.
    pub fn new(exe: impl Into<PathBuf>, cancel: &'a dyn Fn() -> bool) -> Self {
        Self {
            exe: exe.into(),
            args: Vec::new(),
            timeout: Duration::from_secs(120),
            cancel,
        }
    }

    /// Append one argument.
    pub fn arg(mut self, a: impl AsRef<OsStr>) -> Self {
        self.args.push(a.as_ref().to_os_string());
        self
    }

    /// Set the wall-clock limit.
    pub fn timeout(mut self, d: Duration) -> Self {
        self.timeout = d;
        self
    }

    /// Render the command line for diagnostics. Quoted for **display only** — this string
    /// is never executed, and nothing in this module can execute a string.
    pub fn display(&self) -> String {
        let mut s = quote(&self.exe.display().to_string());
        for a in &self.args {
            s.push(' ');
            s.push_str(&quote(&a.to_string_lossy()));
        }
        s
    }

    /// Run to completion.
    pub fn run(self) -> DoResult<Output> {
        if !self.exe.is_file() {
            return Err(DoError::new(
                ErrorCode::UnsupportedByEngine,
                format!(
                    "the measurement tool '{}' is not present in this installation",
                    file_name(&self.exe)
                ),
            )
            .with_detail(format!("looked for {}", self.exe.display())));
        }
        if (self.cancel)() {
            return Err(DoError::canceled());
        }

        let started = Instant::now();
        let mut cmd = Command::new(&self.exe);
        cmd.args(&self.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            // CREATE_NO_WINDOW: these are console programs and must never flash a window
            // over the application.
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }

        let mut child = cmd.spawn().map_err(|e| {
            DoError::new(
                ErrorCode::HelperFailed,
                format!("could not start {}", file_name(&self.exe)),
            )
            .with_detail(format!("{}\ncommand: {}", e, self.display()))
        })?;

        // The readers append into shared buffers rather than returning them, so a kill path
        // can take whatever arrived **without joining**. Joining would defeat the timeout:
        // a killed process can leave a pipe open (a grandchild inherited the handle), and
        // the reader would then block until that unrelated process exited.
        let stdout_buf = collect(child.stdout.take(), STDOUT_LIMIT);
        let stderr_buf = collect(child.stderr.take(), STDERR_LIMIT);

        let outcome = wait_for(&mut child, self.timeout, self.cancel, started);
        let clean_exit = matches!(outcome, Outcome::Exited(_));

        let stdout = harvest(&stdout_buf, clean_exit);
        let stderr = harvest(&stderr_buf, clean_exit);
        let duration = started.elapsed();
        // Both streams are quoted on failure, not just stderr: the libjxl metric tools
        // report "Could not decode distorted image: …" and "Image size mismatch." on
        // **stdout**, so an stderr-only excerpt would show the user an empty reason.
        let context = || {
            format!(
                "command: {}\nstdout:\n{}\nstderr:\n{}",
                self.display(),
                excerpt(&stdout),
                excerpt(&stderr)
            )
        };

        match outcome {
            Outcome::Exited(0) => Ok(Output {
                stdout,
                stderr,
                duration,
            }),
            Outcome::Exited(code) => Err(DoError::new(
                ErrorCode::HelperFailed,
                format!("{} exited with status {code}", file_name(&self.exe)),
            )
            .with_detail(context())),
            Outcome::Signalled => Err(DoError::new(
                ErrorCode::WorkerCrashed,
                format!("{} terminated abnormally", file_name(&self.exe)),
            )
            .with_detail(context())),
            Outcome::TimedOut => Err(DoError::new(
                ErrorCode::LimitExceeded,
                format!(
                    "{} exceeded its {:.0} s time limit and was terminated",
                    file_name(&self.exe),
                    self.timeout.as_secs_f64()
                ),
            )
            .with_detail(context())
            .with_suggestion(
                "Measure a crop or a smaller image, or raise the measurement time limit.",
            )),
            Outcome::Canceled => Err(DoError::canceled()),
            Outcome::Io(e) => Err(DoError::new(
                ErrorCode::HelperFailed,
                format!("waiting for {} failed", file_name(&self.exe)),
            )
            .with_detail(format!("{e}\n{}", context()))),
        }
    }
}

enum Outcome {
    Exited(i32),
    Signalled,
    TimedOut,
    Canceled,
    Io(String),
}

fn wait_for(
    child: &mut Child,
    timeout: Duration,
    cancel: &dyn Fn() -> bool,
    started: Instant,
) -> Outcome {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return match status.code() {
                    Some(c) => Outcome::Exited(c),
                    None => Outcome::Signalled,
                };
            }
            Ok(None) => {}
            Err(e) => return Outcome::Io(e.to_string()),
        }
        if cancel() {
            let _ = child.kill();
            let _ = child.wait();
            return Outcome::Canceled;
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Outcome::TimedOut;
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// A pipe being drained on a background thread, into a buffer the caller can read at any
/// time.
type Shared = Option<Arc<Mutex<Vec<u8>>>>;

/// Start draining `pipe` on its own thread. The thread ends when the pipe closes; it is
/// never joined on a kill path, so it may outlive the [`Invocation`] by as long as some
/// other process holds the write end.
fn collect<R: Read + Send + 'static>(pipe: Option<R>, limit: usize) -> Shared {
    let mut pipe = pipe?;
    let sink = Arc::new(Mutex::new(Vec::new()));
    let handle = Arc::clone(&sink);
    std::thread::spawn(move || read_bounded(&mut pipe, limit, &handle));
    Some(sink)
}

/// Take a copy of what a reader has captured.
///
/// On a clean exit the pipe is already closed, so a short wait lets the reader finish the
/// last few kilobytes — without it a fast-exiting tool's score could be missed. On a kill
/// path nothing is waited for.
fn harvest(sink: &Shared, wait_for_eof: bool) -> Vec<u8> {
    let Some(sink) = sink else {
        return Vec::new();
    };
    if wait_for_eof {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Arc::strong_count(sink) > 1 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    sink.lock().map(|g| g.clone()).unwrap_or_default()
}

/// Read to EOF, appending at most `limit` bytes into `sink` but always draining the pipe so
/// the child cannot block on a full buffer.
fn read_bounded<R: Read>(r: &mut R, limit: usize, sink: &Mutex<Vec<u8>>) {
    let mut buf = [0u8; 8192];
    let mut held = 0usize;
    loop {
        match r.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if held < limit {
                    let take = n.min(limit - held);
                    if let Ok(mut g) = sink.lock() {
                        g.extend_from_slice(&buf[..take]);
                        held = g.len();
                    }
                }
            }
        }
    }
}

fn excerpt(stderr: &[u8]) -> String {
    let s = String::from_utf8_lossy(stderr);
    let t = s.trim();
    if t.len() <= EXCERPT_LIMIT {
        t.to_owned()
    } else {
        // Cut on a character boundary; `floor_char_boundary` is not stable yet.
        let mut end = EXCERPT_LIMIT;
        while end > 0 && !t.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}…", &t[..end])
    }
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.display().to_string())
}

fn quote(s: &str) -> String {
    if s.contains(' ') {
        format!("\"{s}\"")
    } else {
        s.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program present on every supported target, used only to exercise the process
    /// plumbing (exit codes, capture, timeout, cancellation) — never a metric tool.
    fn shell() -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into()))
        } else {
            PathBuf::from("/bin/sh")
        }
    }

    fn script(s: &str) -> [String; 2] {
        if cfg!(windows) {
            ["/C".to_string(), s.to_string()]
        } else {
            ["-c".to_string(), s.to_string()]
        }
    }

    fn run(s: &str, cancel: &dyn Fn() -> bool) -> DoResult<Output> {
        let [a, b] = script(s);
        Invocation::new(shell(), cancel)
            .arg(a)
            .arg(b)
            .timeout(Duration::from_secs(30))
            .run()
    }

    #[test]
    fn a_missing_tool_is_a_gate_not_a_panic() {
        let never = || false;
        let e = Invocation::new("Z:/nope/ssimulacra2.exe", &never)
            .run()
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedByEngine);
        assert!(e.detail.unwrap().contains("ssimulacra2"));
    }

    #[test]
    fn require_tool_appends_the_platform_suffix_and_reports_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let e = require_tool(dir.path(), "ssimulacra2").unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedByEngine);
        let detail = e.detail.unwrap();
        assert!(detail.contains("ssimulacra2"), "{detail}");
        if cfg!(windows) {
            assert!(detail.ends_with(".exe"), "{detail}");
        }
        assert!(e.suggestion.is_some());
    }

    #[test]
    fn stdout_is_captured_on_a_zero_exit() {
        let never = || false;
        let out = run("echo 76.5", &never).unwrap();
        assert_eq!(out.first_line(), "76.5");
    }

    #[test]
    fn a_nonzero_exit_carries_an_stderr_excerpt() {
        let never = || false;
        let e = run("echo bad-input 1>&2 & exit 4", &never).unwrap_err();
        assert_eq!(e.code, ErrorCode::HelperFailed);
        let detail = e.detail.unwrap();
        assert!(detail.contains("bad-input"), "{detail}");
        assert!(detail.contains("command:"), "{detail}");
    }

    /// The metric tools print their failure reason on stdout, so a failure excerpt that
    /// only quoted stderr would show the user nothing at all.
    #[test]
    fn a_nonzero_exit_also_carries_the_stdout_excerpt() {
        let never = || false;
        let e = run("echo Image size mismatch. & exit 1", &never).unwrap_err();
        assert_eq!(e.code, ErrorCode::HelperFailed);
        let detail = e.detail.unwrap();
        assert!(detail.contains("Image size mismatch"), "{detail}");
    }

    #[test]
    fn cancellation_kills_the_child() {
        let always = || true;
        let e = run("exit 0", &always).unwrap_err();
        assert_eq!(e.code, ErrorCode::Canceled);
    }

    /// The child sleeps far longer than the limit; the runner must kill it and say so
    /// rather than blocking the caller.
    #[test]
    fn a_timeout_kills_the_child_and_reports_the_limit() {
        let never = || false;
        let sleeper = if cfg!(windows) {
            // `ping -n 30 127.0.0.1` occupies ~29 s without needing a sleep binary.
            "ping -n 30 127.0.0.1 > NUL"
        } else {
            "sleep 30"
        };
        let [a, b] = script(sleeper);
        let started = Instant::now();
        let e = Invocation::new(shell(), &never)
            .arg(a)
            .arg(b)
            .timeout(Duration::from_millis(300))
            .run()
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::LimitExceeded);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the runner waited for the child instead of killing it: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn stderr_capture_is_bounded() {
        let sink = Mutex::new(Vec::new());
        read_bounded(&mut &[7u8; 100_000][..], 10, &sink);
        assert_eq!(sink.lock().unwrap().len(), 10);
    }

    /// A tool that exits immediately must still have its output collected: the reader
    /// thread is given a moment to reach EOF on the clean-exit path.
    #[test]
    fn a_fast_exiting_tool_does_not_lose_its_output() {
        let never = || false;
        for _ in 0..20 {
            let out = run("echo 12.345", &never).unwrap();
            assert_eq!(out.first_line(), "12.345");
        }
    }

    #[test]
    fn the_displayed_command_quotes_spaces_but_is_never_executed() {
        let never = || false;
        let s = Invocation::new("C:/a b/ssimulacra2.exe", &never)
            .arg("C:/dir with spaces/ref.png")
            .arg("plain.png")
            .display();
        assert!(s.contains("\"C:/dir with spaces/ref.png\""), "{s}");
        assert!(s.ends_with("plain.png"), "{s}");
    }

    #[test]
    fn an_over_long_stderr_excerpt_is_truncated_on_a_char_boundary() {
        let long = "é".repeat(4000).into_bytes();
        let x = excerpt(&long);
        assert!(x.len() <= EXCERPT_LIMIT + 4, "{}", x.len());
        assert!(x.ends_with('…'));
    }
}
