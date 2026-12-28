//! Managed helper-process invocation.
//!
//! Rules (ADR 0001, engineering rules):
//!
//! * Exact executable path plus an **argument array** — never a shell, never a command
//!   string, so no argument can be reinterpreted as syntax.
//! * `stdin` is closed unless bytes are supplied; `stdout`/`stderr` are captured.
//! * stderr capture is bounded ([`STDERR_LIMIT`]); the tail is dropped, not the head, so
//!   the first error line survives.
//! * A non-zero exit becomes [`ErrorCode::HelperFailed`] with stdout and stderr excerpts in
//!   `detail` (several helpers print their failure reason on stdout).
//! * Timeout and cancellation kill the child and reap it; the error says which happened.
//! * A missing executable is [`ErrorCode::UnsupportedByEngine`] with the searched path, so
//!   the capability registry can report a gate instead of crashing.

use do_types::error::{DoError, DoResult, ErrorCode};
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Maximum bytes of stderr retained per invocation.
pub const STDERR_LIMIT: usize = 16 * 1024;
/// Maximum bytes of stdout retained per invocation (version banners, JSON reports).
pub const STDOUT_LIMIT: usize = 4 * 1024 * 1024;
/// How often cancellation is polled while waiting for a child.
pub const POLL_INTERVAL: Duration = Duration::from_millis(25);

/// One helper invocation.
pub struct HelperSpec<'a> {
    /// Absolute path to the executable.
    pub exe: PathBuf,
    /// Arguments, already separated — no quoting, no shell.
    pub args: Vec<OsString>,
    /// Bytes to write to the child's stdin, if any.
    pub stdin: Option<Vec<u8>>,
    /// Wall-clock limit. The child is killed when it elapses.
    pub timeout: Duration,
    /// Cancellation poll; when it returns true the child is killed.
    pub cancel: &'a dyn Fn() -> bool,
    /// Working directory (defaults to the process cwd when `None`).
    pub cwd: Option<PathBuf>,
}

impl<'a> HelperSpec<'a> {
    /// Build a spec with a default 5-minute timeout and no stdin.
    pub fn new(exe: impl Into<PathBuf>, cancel: &'a dyn Fn() -> bool) -> Self {
        Self {
            exe: exe.into(),
            args: Vec::new(),
            stdin: None,
            timeout: Duration::from_secs(300),
            cancel,
            cwd: None,
        }
    }

    /// Append one argument.
    pub fn arg(mut self, a: impl AsRef<OsStr>) -> Self {
        self.args.push(a.as_ref().to_os_string());
        self
    }

    /// Append several arguments.
    pub fn args<I, S>(mut self, it: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        for a in it {
            self.args.push(a.as_ref().to_os_string());
        }
        self
    }

    /// Set the timeout.
    pub fn timeout(mut self, d: Duration) -> Self {
        self.timeout = d;
        self
    }

    /// Provide stdin bytes.
    pub fn stdin(mut self, data: Vec<u8>) -> Self {
        self.stdin = Some(data);
        self
    }

    /// Render the command line for diagnostics (quoted for display only — this string is
    /// never executed).
    pub fn display(&self) -> String {
        let mut s = format!("{:?}", self.exe.display());
        for a in &self.args {
            s.push(' ');
            let a = a.to_string_lossy();
            if a.contains(' ') {
                s.push_str(&format!("{a:?}"));
            } else {
                s.push_str(&a);
            }
        }
        s
    }

    /// Run to completion.
    pub fn run(self) -> DoResult<HelperOutput> {
        run(self)
    }
}

/// Captured result of a successful helper run.
#[derive(Debug, Clone)]
pub struct HelperOutput {
    /// Exit status code (always 0 here; non-zero becomes an error).
    pub status: i32,
    /// Captured stdout, truncated at [`STDOUT_LIMIT`].
    pub stdout: Vec<u8>,
    /// Captured stderr, truncated at [`STDERR_LIMIT`].
    pub stderr: Vec<u8>,
    /// Wall-clock duration.
    pub duration: Duration,
}

impl HelperOutput {
    /// stdout as lossy UTF-8.
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
    /// stderr as lossy UTF-8.
    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
    /// First non-empty line of stdout, else of stderr — how the helper tools report
    /// `--version` (some write it to stderr).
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

/// Run a helper process.
pub fn run(spec: HelperSpec<'_>) -> DoResult<HelperOutput> {
    if !spec.exe.is_file() {
        return Err(DoError::new(
            ErrorCode::UnsupportedByEngine,
            format!(
                "helper executable '{}' is not present in this installation",
                spec.exe
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| spec.exe.display().to_string())
            ),
        )
        .with_detail(format!("looked for {}", spec.exe.display()))
        .with_suggestion(
            "Build the helper (see docs/dev/native-deps.md) or choose another engine",
        ));
    }
    if (spec.cancel)() {
        return Err(DoError::canceled());
    }

    let started = Instant::now();
    let mut cmd = Command::new(&spec.exe);
    cmd.args(&spec.args)
        .stdin(if spec.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = &spec.cwd {
        cmd.current_dir(dir);
    }
    #[cfg(windows)]
    {
        // CREATE_NO_WINDOW: helpers are console programs; never flash a console window.
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }

    let mut child = cmd.spawn().map_err(|e| {
        DoError::new(
            ErrorCode::HelperFailed,
            format!("could not start {}", spec.exe.display()),
        )
        .with_detail(e.to_string())
    })?;

    if let Some(data) = &spec.stdin {
        if let Some(mut si) = child.stdin.take() {
            // A helper that exits before reading all of stdin gives a broken pipe; that is
            // not a failure by itself — the exit status decides.
            let _ = si.write_all(data);
            let _ = si.flush();
        }
    }
    drop(child.stdin.take());

    // Drain the pipes on threads so a chatty helper cannot deadlock on a full pipe buffer.
    // The readers append into shared sinks rather than returning through `join`: a killed
    // child can leave its pipe held open by a grandchild that inherited the handle, and a
    // join would then block until that unrelated process exits — turning a 300 ms timeout
    // into a multi-second wait. Kill paths therefore harvest whatever has arrived and return
    // at once; only a normal exit waits (briefly, bounded) for the readers to finish.
    let out_sink: Sink = Arc::new(Mutex::new(Vec::new()));
    let err_sink: Sink = Arc::new(Mutex::new(Vec::new()));
    let out_handle = child.stdout.take().map(|mut p| {
        let sink = Arc::clone(&out_sink);
        std::thread::spawn(move || read_bounded_into(&mut p, STDOUT_LIMIT, &sink))
    });
    let err_handle = child.stderr.take().map(|mut p| {
        let sink = Arc::clone(&err_sink);
        std::thread::spawn(move || read_bounded_into(&mut p, STDERR_LIMIT, &sink))
    });

    let outcome = wait_with(&mut child, spec.timeout, spec.cancel, started);

    if matches!(outcome, Wait::Exited(_) | Wait::Signalled) {
        // The child is gone; give the readers a bounded moment to drain the pipe tail.
        let deadline = Instant::now() + READER_GRACE;
        for h in [&out_handle, &err_handle].into_iter().flatten() {
            while !h.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
    let stdout = harvest(&out_sink);
    let stderr = harvest(&err_sink);
    let duration = started.elapsed();

    match outcome {
        Wait::Exited(code) => {
            if code == 0 {
                Ok(HelperOutput {
                    status: 0,
                    stdout,
                    stderr,
                    duration,
                })
            } else {
                Err(DoError::new(
                    ErrorCode::HelperFailed,
                    format!(
                        "{} exited with status {code}",
                        spec.exe
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    ),
                )
                .with_detail(failure_detail(&spec, &stdout, &stderr)))
            }
        }
        Wait::Signalled => Err(DoError::new(
            ErrorCode::WorkerCrashed,
            format!("{} terminated abnormally", spec.exe.display()),
        )
        .with_detail(failure_detail(&spec, &stdout, &stderr))),
        Wait::TimedOut => Err(DoError::new(
            ErrorCode::LimitExceeded,
            format!(
                "{} exceeded its {} s time limit and was terminated",
                spec.exe
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                spec.timeout.as_secs()
            ),
        )
        .with_detail(failure_detail(&spec, &stdout, &stderr))),
        Wait::Canceled => Err(DoError::canceled()),
        Wait::Io(e) => Err(DoError::new(
            ErrorCode::HelperFailed,
            format!("waiting for {} failed", spec.exe.display()),
        )
        .with_detail(e)),
    }
}

enum Wait {
    Exited(i32),
    Signalled,
    TimedOut,
    Canceled,
    Io(String),
}

fn wait_with(
    child: &mut Child,
    timeout: Duration,
    cancel: &dyn Fn() -> bool,
    started: Instant,
) -> Wait {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return match status.code() {
                    Some(c) => Wait::Exited(c),
                    None => Wait::Signalled,
                }
            }
            Ok(None) => {}
            Err(e) => return Wait::Io(e.to_string()),
        }
        if cancel() {
            let _ = child.kill();
            let _ = child.wait();
            return Wait::Canceled;
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Wait::TimedOut;
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

type Sink = Arc<Mutex<Vec<u8>>>;

/// How long a normal exit waits for the reader threads to drain the pipe tail.
const READER_GRACE: Duration = Duration::from_secs(2);

fn read_bounded_into<R: Read>(r: &mut R, limit: usize, sink: &Sink) {
    let mut buf = [0u8; 8192];
    loop {
        match r.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if let Ok(mut g) = sink.lock() {
                    if g.len() < limit {
                        let take = n.min(limit - g.len());
                        g.extend_from_slice(&buf[..take]);
                    }
                }
                // Keep draining past the limit so the child never blocks on a full pipe.
            }
        }
    }
}

fn harvest(sink: &Sink) -> Vec<u8> {
    sink.lock().map(|g| g.clone()).unwrap_or_default()
}

/// Detail text for a failed invocation. Both streams are quoted: several helpers (the libjxl
/// metric tools among them) print their failure reason on **stdout**.
fn failure_detail(spec: &HelperSpec<'_>, stdout: &[u8], stderr: &[u8]) -> String {
    format!(
        "command: {}\nstdout:\n{}\nstderr:\n{}",
        spec.display(),
        excerpt(stdout),
        excerpt(stderr)
    )
}

fn excerpt(bytes: &[u8]) -> String {
    const LIMIT: usize = 2048;
    let s = String::from_utf8_lossy(bytes);
    let t = s.trim();
    if t.len() <= LIMIT {
        t.to_owned()
    } else {
        // Cut on a char boundary; slicing a multi-byte sequence would panic.
        let mut cut = LIMIT;
        while !t.is_char_boundary(cut) {
            cut -= 1;
        }
        format!("{}…", &t[..cut])
    }
}

/// Ask a helper for its version by running it with `args` (usually `["--version"]`) and
/// returning the first non-empty output line. Short timeout: a version query that hangs is
/// a broken installation.
pub fn probe_version(exe: &Path, args: &[&str]) -> Result<String, DoError> {
    let never = || false;
    let out = HelperSpec::new(exe, &never)
        .args(args.iter())
        .timeout(Duration::from_secs(20))
        .run()?;
    let line = out.first_line();
    if line.is_empty() {
        Err(DoError::new(
            ErrorCode::HelperFailed,
            format!("{} produced no version output", exe.display()),
        ))
    } else {
        Ok(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell_exe() -> PathBuf {
        // A program guaranteed to exist on every supported target, used only to exercise
        // the process plumbing (exit codes, stdout/stderr capture, timeouts).
        if cfg!(windows) {
            PathBuf::from(std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into()))
        } else {
            PathBuf::from("/bin/sh")
        }
    }

    fn cmd_args(script: &str) -> Vec<String> {
        if cfg!(windows) {
            vec!["/C".to_string(), script.to_string()]
        } else {
            vec!["-c".to_string(), script.to_string()]
        }
    }

    #[test]
    fn missing_executable_is_reported_not_panicked() {
        let never = || false;
        let err = HelperSpec::new("Z:/definitely/not/here.exe", &never)
            .run()
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::UnsupportedByEngine);
        assert!(err.detail.unwrap().contains("not/here.exe"));
    }

    #[test]
    fn captures_stdout_and_zero_exit() {
        let never = || false;
        let out = HelperSpec::new(shell_exe(), &never)
            .args(cmd_args("echo hello-helper"))
            .run()
            .unwrap();
        assert_eq!(out.status, 0);
        assert!(out.stdout_text().contains("hello-helper"), "{out:?}");
        assert_eq!(out.first_line(), "hello-helper");
    }

    #[test]
    fn nonzero_exit_becomes_helper_failed_with_stderr_excerpt() {
        let never = || false;
        let err = HelperSpec::new(shell_exe(), &never)
            .args(cmd_args("echo boom 1>&2 & exit 3"))
            .run()
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::HelperFailed);
        let detail = err.detail.unwrap();
        assert!(detail.contains("boom"), "{detail}");
    }

    #[test]
    fn nonzero_exit_detail_quotes_stdout_too() {
        // The libjxl metric tools report failures on stdout; the detail must carry them.
        let never = || false;
        let err = HelperSpec::new(shell_exe(), &never)
            .args(cmd_args("echo reason-on-stdout & exit 4"))
            .run()
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::HelperFailed);
        let detail = err.detail.unwrap();
        assert!(detail.contains("reason-on-stdout"), "{detail}");
    }

    #[test]
    fn timeout_returns_promptly_even_if_a_grandchild_holds_the_pipe() {
        // `start /b` spawns a detached grandchild that inherits stdout and outlives the
        // killed shell; a join on the reader would block until it exits (~8 s here).
        let never = || false;
        let script = if cfg!(windows) {
            "start /b cmd /c \"ping -n 8 127.0.0.1 >nul\" & ping -n 30 127.0.0.1 >nul"
        } else {
            "(sleep 8 &) ; sleep 30"
        };
        let t0 = Instant::now();
        let err = HelperSpec::new(shell_exe(), &never)
            .args(cmd_args(script))
            .timeout(Duration::from_millis(300))
            .run()
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::LimitExceeded, "{err:?}");
        assert!(
            t0.elapsed() < Duration::from_secs(3),
            "timeout took {:?}; the reader join blocked on the grandchild",
            t0.elapsed()
        );
    }

    #[test]
    fn excerpt_cuts_on_a_char_boundary() {
        let long: String = "é".repeat(2000); // 4000 bytes, boundary falls mid-char at 2048
        let e = excerpt(long.as_bytes());
        assert!(e.ends_with('…') && e.len() <= 2048 + '…'.len_utf8());
    }

    #[test]
    fn cancel_kills_the_child() {
        let always = || true;
        let err = HelperSpec::new(shell_exe(), &always)
            .args(cmd_args("exit 0"))
            .run()
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Canceled);
    }

    #[test]
    fn stdin_is_delivered() {
        let never = || false;
        // `sort` copies stdin to stdout on both platforms and needs no quoting, so the
        // test exercises the pipe rather than `cmd.exe`'s argument mangling.
        let script = "sort";
        let out = HelperSpec::new(shell_exe(), &never)
            .args(cmd_args(script))
            .stdin(b"piped-input\n".to_vec())
            .run()
            .unwrap();
        assert!(out.stdout_text().contains("piped-input"), "{out:?}");
    }

    #[test]
    fn display_never_builds_a_shell_string_with_unquoted_spaces() {
        let never = || false;
        let s = HelperSpec::new("C:/a b/tool.exe", &never)
            .arg("--out")
            .arg("C:/dir with spaces/x.png")
            .display();
        assert!(s.contains("\"C:/dir with spaces/x.png\""), "{s}");
    }
}
