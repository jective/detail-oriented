//! The commit procedure: how a finished artifact becomes a user file.
//!
//! The worker has already produced a **complete** encoded artifact in the session scratch
//! directory. This module moves it to its destination without ever putting the user's
//! existing data at risk. The procedure, in order:
//!
//! 1. Refuse `source == destination`.
//! 2. Create `.do-tmp-<uuid>` **in the destination directory**, so the final step is a
//!    rename inside one volume and never a cross-volume copy that could fail half way.
//! 3. Stream the artifact into the temp file, hashing as we go and checking the
//!    cancellation flag between chunks.
//! 4. `fsync` the temp file.
//! 5. Verify: on-disk size equals the expected size, and the BLAKE3 digest read back
//!    from disk equals the expected digest.
//! 6. Optionally set the temp file's modification time, so the rename carries it over.
//! 7. **Re-check the collision.** The destination may have appeared since preflight.
//!    Under `Skip` we skip, under `Rename` we pick a new free name, under `Backup` we
//!    move the existing file aside, under `Overwrite` we proceed.
//! 8. `std::fs::rename(temp, dest)`.
//!
//! Every early exit removes the temp file (an RAII guard, so a panic cleans up too) and
//! leaves both the source and any existing destination untouched.
//!
//! ## Atomicity of step 8, per OS
//!
//! * **Windows**: `std::fs::rename` calls `MoveFileExW` with `MOVEFILE_REPLACE_EXISTING`.
//!   Within one volume this replaces the destination directory entry atomically with
//!   respect to other processes: a reader sees either the old file or the new one, never a
//!   partial file. It fails if the destination is a directory, or if another process holds
//!   the destination open without `FILE_SHARE_DELETE` — that failure is surfaced as an
//!   `Io` error with the original left in place.
//! * **Unix**: `rename(2)` is atomic within a filesystem and silently replaces the
//!   destination.
//! * Neither is atomic *across* volumes, which is exactly why the temp file is created in
//!   the destination directory rather than in the scratch directory or `%TEMP%`.
//!
//! ## Timestamp preservation
//!
//! Only the modification time is preserved, using [`std::fs::File::set_modified`].
//! Portable Rust has no API for creation time (Windows `SetFileTime` birth time; Linux
//! `statx` birth time is read-only) or for the access time, so those are left to the OS:
//! the output's creation time is when it was written, and its access time is whatever the
//! volume's mount options produce. This is stated in the UI next to the option.

use crate::{next_free_backup, next_free_rename};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::output::CollisionPolicy;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Prefix of every temporary file this crate creates.
pub const TEMP_PREFIX: &str = ".do-tmp-";

/// Bytes streamed between cancellation checks.
const CHUNK: usize = 256 * 1024;

/// A destination byte sink. Abstracted so tests can inject failures (disk full, short
/// write) without needing a full volume.
pub trait Sink: Write {
    /// Flush to durable storage (`File::sync_all`).
    fn sync(&mut self) -> io::Result<()>;
}

/// Creates [`Sink`]s for a path.
pub trait SinkFactory {
    /// Create (or truncate) the file at `path`.
    fn create(&self, path: &Path) -> io::Result<Box<dyn Sink>>;
}

struct FileSink(File);

impl Write for FileSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl Sink for FileSink {
    fn sync(&mut self) -> io::Result<()> {
        self.0.sync_all()
    }
}

/// The production sink factory: real files.
#[derive(Debug, Clone, Copy, Default)]
pub struct FileSinkFactory;

impl SinkFactory for FileSinkFactory {
    fn create(&self, path: &Path) -> io::Result<Box<dyn Sink>> {
        let f = OpenOptions::new().write(true).create_new(true).open(path)?;
        Ok(Box::new(FileSink(f)))
    }
}

/// Everything needed to place one artifact.
#[derive(Debug, Clone)]
pub struct CommitRequest<'a> {
    /// Complete encoded artifact, inside the session scratch directory.
    pub artifact: &'a Path,
    /// Authorised destination path (see [`crate::authorize::PathAuthority::authorize_write`]).
    pub dest: &'a Path,
    /// The source file. Only used for the `source == destination` check; never modified.
    pub source: &'a Path,
    /// Collision policy chosen by the user.
    pub policy: CollisionPolicy,
    /// Expected artifact size in bytes, as reported by the worker.
    pub expected_bytes: u64,
    /// Expected BLAKE3 hex digest, as reported by the worker.
    pub expected_digest: &'a str,
    /// Modification time to stamp on the output, if the user asked for it.
    pub preserve_mtime: Option<SystemTime>,
    /// Re-read the temp file from disk to verify the digest. Default (`true`) in
    /// production; tests that inject a partial-write failure never get this far.
    pub verify_readback: bool,
}

impl<'a> CommitRequest<'a> {
    /// A request with `verify_readback` on and no timestamp preservation.
    pub fn new(
        artifact: &'a Path,
        dest: &'a Path,
        source: &'a Path,
        policy: CollisionPolicy,
        expected_bytes: u64,
        expected_digest: &'a str,
    ) -> Self {
        Self {
            artifact,
            dest,
            source,
            policy,
            expected_bytes,
            expected_digest,
            preserve_mtime: None,
            verify_readback: true,
        }
    }
}

/// Why an item was skipped instead of written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// The destination already existed at commit time and the policy is `Skip`.
    /// This is also the outcome of the overwrite race: preflight saw nothing, another
    /// process created the file, and we refuse to clobber it.
    DestinationExists,
}

impl SkipReason {
    /// Stable code used in reports and preflight issues.
    pub fn code(self) -> &'static str {
        match self {
            SkipReason::DestinationExists => "collision_destination_exists",
        }
    }
}

/// Result of a successful commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitOutcome {
    /// The file was written.
    Written {
        /// Final path (may differ from `dest` under `Rename`).
        dest: PathBuf,
        /// Bytes written.
        bytes: u64,
        /// Where the previous file was moved, under `Backup`.
        backup: Option<PathBuf>,
        /// True if an existing file was replaced.
        replaced: bool,
        /// True if the requested modification time could not be applied.
        mtime_not_applied: bool,
    },
    /// Nothing was written.
    Skipped {
        /// Path that was in the way.
        dest: PathBuf,
        /// Reason.
        reason: SkipReason,
    },
}

/// Deletes the temp file unless disarmed.
struct TempGuard(Option<PathBuf>);

impl TempGuard {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            if let Err(e) = std::fs::remove_file(&p) {
                if e.kind() != io::ErrorKind::NotFound {
                    tracing::warn!(path = %p.display(), error = %e, "could not remove temp file");
                }
            }
        }
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn io_error(context: &str, path: &Path, e: io::Error) -> DoError {
    let code = match e.kind() {
        io::ErrorKind::StorageFull => ErrorCode::DiskFull,
        io::ErrorKind::PermissionDenied => ErrorCode::Io,
        _ => ErrorCode::Io,
    };
    let message = if code == ErrorCode::DiskFull {
        format!(
            "The disk holding \"{}\" is full; nothing was changed",
            crate::display_path(path)
        )
    } else {
        format!(
            "{context} failed for \"{}\": {e}",
            crate::display_path(path)
        )
    };
    DoError::new(code, message).with_detail(format!("{context}({}): {e:?}", path.display()))
}

/// Place `req.artifact` at `req.dest`. See the module documentation for the procedure.
///
/// `cancel` is polled between chunks; a cancelled commit removes the temp file and returns
/// `ErrorCode::Canceled` with the destination untouched.
pub fn commit(
    req: &CommitRequest<'_>,
    factory: &dyn SinkFactory,
    cancel: &dyn Fn() -> bool,
) -> DoResult<CommitOutcome> {
    if same_file(req.source, req.dest) {
        return Err(DoError::new(
            ErrorCode::PreflightRejected,
            format!(
                "The output would replace the source file \"{}\"",
                crate::display_path(req.source)
            ),
        )
        .with_detail("source == destination")
        .with_suggestion(
            "Choose an output folder, or add a suffix such as \"{name}-web.{ext}\" to the naming template.",
        ));
    }

    let dir = req.dest.parent().ok_or_else(|| {
        DoError::new(
            ErrorCode::PreflightRejected,
            "Destination has no parent directory",
        )
    })?;
    std::fs::create_dir_all(dir).map_err(|e| io_error("create output folder", dir, e))?;

    let temp = dir.join(format!("{TEMP_PREFIX}{}", uuid::Uuid::new_v4().simple()));
    let mut guard = TempGuard(Some(temp.clone()));

    // --- 3. stream + hash -------------------------------------------------------------
    let mut src =
        File::open(req.artifact).map_err(|e| io_error("open encoded artifact", req.artifact, e))?;
    let mut sink = factory
        .create(&temp)
        .map_err(|e| io_error("create temporary file", &temp, e))?;
    let mut hasher = blake3::Hasher::new();
    let mut written: u64 = 0;
    let mut buf = vec![0u8; CHUNK];
    loop {
        if cancel() {
            return Err(DoError::canceled());
        }
        let n = src
            .read(&mut buf)
            .map_err(|e| io_error("read encoded artifact", req.artifact, e))?;
        if n == 0 {
            break;
        }
        sink.write_all(&buf[..n])
            .map_err(|e| io_error("write temporary file", &temp, e))?;
        hasher.update(&buf[..n]);
        written += n as u64;
    }

    // --- 4. fsync ---------------------------------------------------------------------
    sink.flush()
        .map_err(|e| io_error("flush temporary file", &temp, e))?;
    sink.sync()
        .map_err(|e| io_error("fsync temporary file", &temp, e))?;
    drop(sink);

    // --- 5. verify --------------------------------------------------------------------
    if written != req.expected_bytes {
        return Err(verification_error(format!(
            "wrote {written} bytes but the encoder reported {}",
            req.expected_bytes
        )));
    }
    let streamed = hasher.finalize().to_hex().to_string();
    if streamed != req.expected_digest {
        return Err(verification_error(format!(
            "digest of the copied bytes ({streamed}) does not match the encoder's ({})",
            req.expected_digest
        )));
    }
    let on_disk = std::fs::metadata(&temp)
        .map_err(|e| io_error("stat temporary file", &temp, e))?
        .len();
    if on_disk != req.expected_bytes {
        return Err(verification_error(format!(
            "temporary file is {on_disk} bytes on disk, expected {}",
            req.expected_bytes
        )));
    }
    if req.verify_readback {
        let readback = hash_file(&temp)?;
        if readback != req.expected_digest {
            return Err(verification_error(format!(
                "digest read back from disk ({readback}) does not match the encoder's ({})",
                req.expected_digest
            )));
        }
    }

    // --- 6. timestamp -----------------------------------------------------------------
    let mut mtime_not_applied = false;
    if let Some(t) = req.preserve_mtime {
        match OpenOptions::new().write(true).open(&temp) {
            Ok(f) => {
                if let Err(e) = f.set_modified(t) {
                    tracing::warn!(error = %e, "modification time could not be set");
                    mtime_not_applied = true;
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "could not reopen temp file to set its timestamp");
                mtime_not_applied = true;
            }
        }
    }

    // --- 7. re-check the collision ----------------------------------------------------
    if cancel() {
        return Err(DoError::canceled());
    }
    let mut final_dest = req.dest.to_path_buf();
    let mut backup = None;
    let mut replaced = false;
    if final_dest.exists() {
        match req.policy {
            CollisionPolicy::Skip => {
                return Ok(CommitOutcome::Skipped {
                    dest: final_dest,
                    reason: SkipReason::DestinationExists,
                });
            }
            CollisionPolicy::Rename => {
                final_dest = next_free_rename(&final_dest);
                if same_file(req.source, &final_dest) {
                    return Err(DoError::new(
                        ErrorCode::PreflightRejected,
                        "The renamed output would replace the source file",
                    ));
                }
            }
            CollisionPolicy::Backup => {
                let b = next_free_backup(&final_dest);
                std::fs::rename(&final_dest, &b)
                    .map_err(|e| io_error("move the existing file to a backup", &final_dest, e))?;
                backup = Some(b);
            }
            CollisionPolicy::Overwrite => {
                replaced = true;
            }
        }
    }

    // --- 8. atomic replace ------------------------------------------------------------
    match std::fs::rename(&temp, &final_dest) {
        Ok(()) => {}
        Err(e) => {
            // Put the backup back so the user is not left with neither file.
            if let Some(b) = &backup {
                if let Err(re) = std::fs::rename(b, &final_dest) {
                    tracing::error!(
                        backup = %b.display(), error = %re,
                        "could not restore the backup after a failed replace"
                    );
                }
            }
            return Err(io_error("replace the destination file", &final_dest, e));
        }
    }
    guard.disarm();

    Ok(CommitOutcome::Written {
        dest: final_dest,
        bytes: written,
        backup,
        replaced,
        mtime_not_applied,
    })
}

fn verification_error(detail: String) -> DoError {
    DoError::new(
        ErrorCode::VerificationFailed,
        "The written file did not match the encoder's output; nothing was replaced",
    )
    .with_detail(detail)
    .with_suggestion("Check the destination volume for errors and try again.")
}

/// BLAKE3 hex digest of a file's contents.
pub fn hash_file(path: &Path) -> DoResult<String> {
    let mut f = File::open(path).map_err(|e| io_error("open", path, e))?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = f.read(&mut buf).map_err(|e| io_error("read", path, e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// Number of `.do-tmp-*` files left behind in `dir` (used by tests and by the
/// scratch-directory sweeper at startup).
pub fn stale_temp_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().starts_with(TEMP_PREFIX) {
                out.push(e.path());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    /// A sink that accepts `limit` bytes and then fails with `kind`.
    ///
    /// Named `Fake*` and confined to tests, per the workspace conventions. It writes to a
    /// real file so the test can assert that the partial temp file is cleaned up.
    struct FakeSink {
        file: File,
        remaining: u64,
        kind: io::ErrorKind,
    }

    impl Write for FakeSink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.remaining == 0 {
                return Err(io::Error::new(self.kind, "FakeSink limit reached"));
            }
            let n = buf.len().min(self.remaining as usize);
            let n = self.file.write(&buf[..n])?;
            self.remaining -= n as u64;
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.file.flush()
        }
    }

    impl Sink for FakeSink {
        fn sync(&mut self) -> io::Result<()> {
            self.file.sync_all()
        }
    }

    struct FakeSinkFactory {
        limit: u64,
        kind: io::ErrorKind,
        created: Arc<AtomicU64>,
    }

    impl SinkFactory for FakeSinkFactory {
        fn create(&self, path: &Path) -> io::Result<Box<dyn Sink>> {
            self.created.fetch_add(1, Ordering::SeqCst);
            let file = OpenOptions::new().write(true).create_new(true).open(path)?;
            Ok(Box::new(FakeSink {
                file,
                remaining: self.limit,
                kind: self.kind,
            }))
        }
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        scratch: PathBuf,
        out: PathBuf,
        src: PathBuf,
        artifact: PathBuf,
        bytes: Vec<u8>,
        digest: String,
    }

    fn fixture(payload_len: usize) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let scratch = dir.path().join("scratch");
        let out = dir.path().join("out");
        std::fs::create_dir_all(&scratch).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        let bytes: Vec<u8> = (0..payload_len).map(|i| (i % 251) as u8).collect();
        let artifact = scratch.join("encoded.bin");
        std::fs::write(&artifact, &bytes).unwrap();
        let src = dir.path().join("source.png");
        std::fs::write(&src, b"the original source file").unwrap();
        let digest = blake3::hash(&bytes).to_hex().to_string();
        Fixture {
            _dir: dir,
            scratch,
            out,
            src,
            artifact,
            bytes,
            digest,
        }
    }

    fn request<'a>(f: &'a Fixture, dest: &'a Path, policy: CollisionPolicy) -> CommitRequest<'a> {
        CommitRequest::new(
            &f.artifact,
            dest,
            &f.src,
            policy,
            f.bytes.len() as u64,
            &f.digest,
        )
    }

    fn never() -> impl Fn() -> bool {
        || false
    }

    #[test]
    fn writes_and_verifies() {
        let f = fixture(700_000);
        let dest = f.out.join("a.jpg");
        let outcome = commit(
            &request(&f, &dest, CollisionPolicy::Skip),
            &FileSinkFactory,
            &never(),
        )
        .unwrap();
        match outcome {
            CommitOutcome::Written { dest: d, bytes, .. } => {
                assert_eq!(d, dest);
                assert_eq!(bytes, f.bytes.len() as u64);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(std::fs::read(&dest).unwrap(), f.bytes);
        assert!(stale_temp_files(&f.out).is_empty());
        // The source is untouched.
        assert_eq!(
            std::fs::read(&f.src).unwrap(),
            b"the original source file".to_vec()
        );
    }

    #[test]
    fn source_equals_destination_is_rejected() {
        let f = fixture(16);
        let src = f.src.clone();
        let err = commit(
            &request(&f, &src, CollisionPolicy::Overwrite),
            &FileSinkFactory,
            &never(),
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::PreflightRejected);
        assert_eq!(
            std::fs::read(&f.src).unwrap(),
            b"the original source file".to_vec()
        );
    }

    #[test]
    fn skip_policy_leaves_existing_file() {
        let f = fixture(64);
        let dest = f.out.join("a.jpg");
        std::fs::write(&dest, b"existing").unwrap();
        let outcome = commit(
            &request(&f, &dest, CollisionPolicy::Skip),
            &FileSinkFactory,
            &never(),
        )
        .unwrap();
        assert_eq!(
            outcome,
            CommitOutcome::Skipped {
                dest: dest.clone(),
                reason: SkipReason::DestinationExists
            }
        );
        assert_eq!(std::fs::read(&dest).unwrap(), b"existing".to_vec());
        assert!(stale_temp_files(&f.out).is_empty());
    }

    #[test]
    fn rename_policy_picks_a_free_name() {
        let f = fixture(64);
        let dest = f.out.join("a.jpg");
        std::fs::write(&dest, b"existing").unwrap();
        let outcome = commit(
            &request(&f, &dest, CollisionPolicy::Rename),
            &FileSinkFactory,
            &never(),
        )
        .unwrap();
        let CommitOutcome::Written { dest: d, .. } = outcome else {
            panic!("expected Written");
        };
        assert_eq!(d, f.out.join("a (2).jpg"));
        assert_eq!(std::fs::read(&dest).unwrap(), b"existing".to_vec());
        assert_eq!(std::fs::read(&d).unwrap(), f.bytes);
    }

    #[test]
    fn backup_policy_moves_the_existing_file_aside() {
        let f = fixture(64);
        let dest = f.out.join("a.jpg");
        std::fs::write(&dest, b"existing").unwrap();
        let outcome = commit(
            &request(&f, &dest, CollisionPolicy::Backup),
            &FileSinkFactory,
            &never(),
        )
        .unwrap();
        let CommitOutcome::Written { backup, .. } = outcome else {
            panic!("expected Written");
        };
        let backup = backup.expect("a backup path");
        assert_eq!(std::fs::read(&backup).unwrap(), b"existing".to_vec());
        assert_eq!(std::fs::read(&dest).unwrap(), f.bytes);
    }

    #[test]
    fn overwrite_policy_replaces() {
        let f = fixture(64);
        let dest = f.out.join("a.jpg");
        std::fs::write(&dest, b"existing").unwrap();
        let outcome = commit(
            &request(&f, &dest, CollisionPolicy::Overwrite),
            &FileSinkFactory,
            &never(),
        )
        .unwrap();
        assert!(matches!(
            outcome,
            CommitOutcome::Written { replaced: true, .. }
        ));
        assert_eq!(std::fs::read(&dest).unwrap(), f.bytes);
    }

    /// The overwrite race: preflight saw a free name, then something else created the
    /// file while the encode was running. The commit-time re-check must notice.
    #[test]
    fn collision_appearing_after_preflight_is_detected_at_commit() {
        let f = fixture(4 * CHUNK); // several chunks, so the race window is real
        let dest = f.out.join("race.jpg");
        assert!(!dest.exists(), "preflight would have seen a free name");

        // Simulate the interloper from inside the cancellation callback, which the copy
        // loop polls between chunks — a deterministic stand-in for another process.
        let dest_for_closure = dest.clone();
        let ticks = AtomicU64::new(0);
        let interlope = move || {
            if ticks.fetch_add(1, Ordering::SeqCst) == 1 {
                std::fs::write(&dest_for_closure, b"someone else got here first").unwrap();
            }
            false
        };

        let outcome = commit(
            &request(&f, &dest, CollisionPolicy::Skip),
            &FileSinkFactory,
            &interlope,
        )
        .unwrap();
        assert_eq!(
            outcome,
            CommitOutcome::Skipped {
                dest: dest.clone(),
                reason: SkipReason::DestinationExists
            }
        );
        assert_eq!(
            std::fs::read(&dest).unwrap(),
            b"someone else got here first".to_vec()
        );
        assert!(stale_temp_files(&f.out).is_empty());
    }

    #[test]
    fn disk_full_midway_leaves_everything_intact() {
        let f = fixture(3 * CHUNK);
        let dest = f.out.join("a.jpg");
        std::fs::write(&dest, b"existing").unwrap();
        let created = Arc::new(AtomicU64::new(0));
        let factory = FakeSinkFactory {
            limit: CHUNK as u64 + 17,
            kind: io::ErrorKind::StorageFull,
            created: created.clone(),
        };
        let err = commit(
            &request(&f, &dest, CollisionPolicy::Overwrite),
            &factory,
            &never(),
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::DiskFull);
        assert_eq!(created.load(Ordering::SeqCst), 1);
        assert_eq!(std::fs::read(&dest).unwrap(), b"existing".to_vec());
        assert!(
            stale_temp_files(&f.out).is_empty(),
            "the partial temp file must be removed"
        );
    }

    #[test]
    fn permission_error_from_the_sink_is_reported_as_io() {
        let f = fixture(2 * CHUNK);
        let dest = f.out.join("a.jpg");
        let factory = FakeSinkFactory {
            limit: 8,
            kind: io::ErrorKind::PermissionDenied,
            created: Arc::new(AtomicU64::new(0)),
        };
        let err = commit(
            &request(&f, &dest, CollisionPolicy::Overwrite),
            &factory,
            &never(),
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::Io);
        assert!(!dest.exists());
        assert!(stale_temp_files(&f.out).is_empty());
    }

    #[test]
    fn cancellation_mid_write_leaves_the_original_intact() {
        let f = fixture(6 * CHUNK);
        let dest = f.out.join("a.jpg");
        std::fs::write(&dest, b"original destination contents").unwrap();
        let ticks = AtomicU64::new(0);
        let cancel_after_two_chunks = move || ticks.fetch_add(1, Ordering::SeqCst) >= 2;
        let err = commit(
            &request(&f, &dest, CollisionPolicy::Overwrite),
            &FileSinkFactory,
            &cancel_after_two_chunks,
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::Canceled);
        assert_eq!(
            std::fs::read(&dest).unwrap(),
            b"original destination contents".to_vec()
        );
        assert_eq!(
            std::fs::read(&f.src).unwrap(),
            b"the original source file".to_vec()
        );
        assert!(stale_temp_files(&f.out).is_empty());
    }

    #[test]
    fn wrong_expected_size_fails_verification() {
        let f = fixture(1024);
        let dest = f.out.join("a.jpg");
        let mut req = request(&f, &dest, CollisionPolicy::Overwrite);
        req.expected_bytes = 1025;
        let err = commit(&req, &FileSinkFactory, &never()).unwrap_err();
        assert_eq!(err.code, ErrorCode::VerificationFailed);
        assert!(!dest.exists());
        assert!(stale_temp_files(&f.out).is_empty());
    }

    #[test]
    fn wrong_expected_digest_fails_verification() {
        let f = fixture(1024);
        let dest = f.out.join("a.jpg");
        let bad = "0".repeat(64);
        let mut req = request(&f, &dest, CollisionPolicy::Overwrite);
        req.expected_digest = &bad;
        let err = commit(&req, &FileSinkFactory, &never()).unwrap_err();
        assert_eq!(err.code, ErrorCode::VerificationFailed);
        assert!(!dest.exists());
    }

    #[test]
    fn temp_file_is_created_in_the_destination_directory() {
        // Assert on the invariant that makes the rename atomic: while the sink is open the
        // temp file must sit next to the destination, not in the scratch directory.
        let f = fixture(64);
        let dest = f.out.join("a.jpg");
        struct Spy(PathBuf);
        impl SinkFactory for Spy {
            fn create(&self, path: &Path) -> io::Result<Box<dyn Sink>> {
                assert_eq!(path.parent().unwrap(), self.0.as_path());
                assert!(path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(TEMP_PREFIX));
                FileSinkFactory.create(path)
            }
        }
        commit(
            &request(&f, &dest, CollisionPolicy::Overwrite),
            &Spy(f.out.clone()),
            &never(),
        )
        .unwrap();
        assert!(f.scratch.join("encoded.bin").exists(), "artifact preserved");
    }

    #[test]
    fn mtime_is_preserved_when_requested() {
        let f = fixture(64);
        let dest = f.out.join("a.jpg");
        let when = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
        let mut req = request(&f, &dest, CollisionPolicy::Overwrite);
        req.preserve_mtime = Some(when);
        let outcome = commit(&req, &FileSinkFactory, &never()).unwrap();
        assert!(matches!(
            outcome,
            CommitOutcome::Written {
                mtime_not_applied: false,
                ..
            }
        ));
        let got = std::fs::metadata(&dest).unwrap().modified().unwrap();
        let delta = got
            .duration_since(when)
            .or_else(|_| when.duration_since(got))
            .unwrap();
        assert!(delta.as_secs() <= 2, "mtime drifted by {delta:?}");
    }

    // ===================================================================================
    // durability, atomicity and the never-delete-source rule
    // ===================================================================================

    /// A sink that records whether `sync` was called, and how many bytes had been written
    /// when it was. Named `Fake*` and confined to tests, per the workspace conventions.
    struct FakeSyncRecordingSink {
        file: File,
        written: u64,
        synced_at: Arc<Mutex<Option<u64>>>,
    }

    impl Write for FakeSyncRecordingSink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let n = self.file.write(buf)?;
            self.written += n as u64;
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.file.flush()
        }
    }

    impl Sink for FakeSyncRecordingSink {
        fn sync(&mut self) -> io::Result<()> {
            *self.synced_at.lock().unwrap() = Some(self.written);
            self.file.sync_all()
        }
    }

    struct FakeSyncRecordingFactory {
        synced_at: Arc<Mutex<Option<u64>>>,
    }

    impl SinkFactory for FakeSyncRecordingFactory {
        fn create(&self, path: &Path) -> io::Result<Box<dyn Sink>> {
            let file = OpenOptions::new().write(true).create_new(true).open(path)?;
            Ok(Box::new(FakeSyncRecordingSink {
                file,
                written: 0,
                synced_at: self.synced_at.clone(),
            }))
        }
    }

    #[test]
    fn the_temp_file_is_fsynced_after_every_byte_and_before_the_rename() {
        let f = fixture(500_000);
        let dest = f.out.join("synced.jpg");
        let synced_at = Arc::new(Mutex::new(None));
        let factory = FakeSyncRecordingFactory {
            synced_at: synced_at.clone(),
        };
        let outcome = commit(
            &request(&f, &dest, CollisionPolicy::Skip),
            &factory,
            &never(),
        )
        .unwrap();
        assert!(matches!(outcome, CommitOutcome::Written { .. }));
        // `sync` ran, and it ran once the whole payload was in the file — a flush of a
        // partial buffer followed by a rename would leave a file the OS had never been
        // told to persist.
        assert_eq!(
            *synced_at.lock().unwrap(),
            Some(f.bytes.len() as u64),
            "fsync must happen after the last byte and before the rename"
        );
        assert_eq!(std::fs::read(&dest).unwrap(), f.bytes);
    }

    #[test]
    fn a_failed_verification_leaves_the_existing_destination_byte_identical() {
        // The atomic-replace guarantee stated as a property: until the rename runs, the
        // user's existing file is exactly as it was. This is why the temp file is written
        // in the destination directory and verified there, rather than the destination
        // being opened and rewritten in place.
        let f = fixture(4096);
        let dest = f.out.join("existing.jpg");
        let original = b"the file the user already had".to_vec();
        std::fs::write(&dest, &original).unwrap();

        let mut req = request(&f, &dest, CollisionPolicy::Overwrite);
        // A digest the artifact does not have: verification fails after the temp file is
        // complete and fsynced, i.e. at the last possible moment before the rename.
        let wrong = "0".repeat(64);
        req.expected_digest = &wrong;
        let err = commit(&req, &FileSinkFactory, &never()).unwrap_err();
        assert_eq!(err.code, ErrorCode::VerificationFailed);

        assert_eq!(std::fs::read(&dest).unwrap(), original);
        assert!(stale_temp_files(&f.out).is_empty(), "temp file left behind");
        assert_eq!(
            std::fs::read(&f.src).unwrap(),
            b"the original source file".to_vec()
        );
    }

    #[test]
    fn the_source_survives_every_policy_and_every_failure() {
        // "Never delete the source" is the one rule with no exception in the brief, so it
        // is asserted across the whole cross-product rather than in one happy path.
        let policies = [
            CollisionPolicy::Skip,
            CollisionPolicy::Rename,
            CollisionPolicy::Overwrite,
            CollisionPolicy::Backup,
        ];
        for policy in policies {
            // (a) clean write, with and without an existing destination
            for pre_existing in [false, true] {
                let f = fixture(2048);
                let dest = f.out.join("out.jpg");
                if pre_existing {
                    std::fs::write(&dest, b"already here").unwrap();
                }
                let _ = commit(&request(&f, &dest, policy), &FileSinkFactory, &never());
                assert_eq!(
                    std::fs::read(&f.src).unwrap(),
                    b"the original source file".to_vec(),
                    "{policy:?} pre_existing={pre_existing} destroyed the source"
                );
                assert!(f.src.is_file());
            }

            // (b) the write fails part way (disk full)
            let f = fixture(600_000);
            let dest = f.out.join("out.jpg");
            let created = Arc::new(AtomicU64::new(0));
            let factory = FakeSinkFactory {
                limit: 1024,
                kind: io::ErrorKind::StorageFull,
                created: created.clone(),
            };
            let err = commit(&request(&f, &dest, policy), &factory, &never()).unwrap_err();
            assert_eq!(err.code, ErrorCode::DiskFull);
            assert_eq!(created.load(Ordering::SeqCst), 1);
            assert!(f.src.is_file(), "{policy:?} lost the source on a disk-full");
            assert_eq!(
                std::fs::read(&f.src).unwrap(),
                b"the original source file".to_vec()
            );

            // (c) cancelled mid-write
            let f = fixture(600_000);
            let dest = f.out.join("out.jpg");
            let err = commit(&request(&f, &dest, policy), &FileSinkFactory, &|| true).unwrap_err();
            assert_eq!(err.code, ErrorCode::Canceled);
            assert!(f.src.is_file(), "{policy:?} lost the source on a cancel");
            assert!(!dest.exists(), "{policy:?} left a partial output behind");
        }
    }

    #[test]
    fn the_artifact_is_copied_not_moved_so_a_failed_commit_can_be_retried() {
        // The scratch artifact must still be there after a failure: the scheduler's
        // retry-failed path re-commits it rather than re-encoding.
        let f = fixture(4096);
        let dest = f.out.join("a.jpg");
        let mut req = request(&f, &dest, CollisionPolicy::Skip);
        let wrong = "1".repeat(64);
        req.expected_digest = &wrong;
        assert!(commit(&req, &FileSinkFactory, &never()).is_err());
        assert_eq!(std::fs::read(&f.artifact).unwrap(), f.bytes);
    }

    #[test]
    fn a_path_longer_than_the_legacy_windows_limit_is_written_and_reads_back() {
        // Windows' legacy MAX_PATH is 260 characters. The authority hands the writer a
        // canonicalised destination, which on Windows is already in extended-length
        // (`\\?\`) form, and that is what makes this work; the test exists because the
        // preflight report *tells the user* it will work.
        let f = fixture(8192);
        // Nested directories rather than one enormous name: a single component is capped
        // at 255 characters by the filesystem itself.
        let mut deep = f.out.clone();
        for i in 0..12 {
            deep = deep.join(format!("{i}-{}", "d".repeat(18)));
        }
        std::fs::create_dir_all(&deep).unwrap();

        let mut auth = crate::authorize::PathAuthority::new();
        auth.register_output_root(&f.out).unwrap();
        let dest = auth
            .authorize_write(&deep.join("a-fairly-long-output-name.jpg"))
            .expect("a long destination under an authorised root is writable");
        assert!(
            crate::display_path(&dest).chars().count() > crate::LEGACY_MAX_PATH,
            "the test path is only {} characters, which does not exercise the limit",
            crate::display_path(&dest).chars().count()
        );

        let outcome = commit(
            &request(&f, &dest, CollisionPolicy::Overwrite),
            &FileSinkFactory,
            &never(),
        )
        .unwrap();
        match outcome {
            CommitOutcome::Written { dest: d, bytes, .. } => {
                assert_eq!(bytes, f.bytes.len() as u64);
                assert_eq!(std::fs::read(&d).unwrap(), f.bytes);
            }
            other => panic!("{other:?}"),
        }
        assert!(stale_temp_files(&deep).is_empty());
    }

    #[test]
    fn a_non_ascii_destination_name_round_trips_through_the_whole_commit() {
        let f = fixture(4096);
        // Precomposed and decomposed forms of the same word, plus scripts outside
        // Latin-1, plus an emoji: all legal on NTFS and APFS.
        for name in [
            "Ünicode-café.jpg",
            "U\u{0308}nicode-cafe\u{0301}.jpg",
            "日本語のファイル.jpg",
            "фотография.jpg",
            "photo-\u{1F4F8}.jpg",
        ] {
            let dest = f.out.join(name);
            let outcome = commit(
                &request(&f, &dest, CollisionPolicy::Overwrite),
                &FileSinkFactory,
                &never(),
            )
            .unwrap_or_else(|e| panic!("{name} failed: {e:?}"));
            match outcome {
                CommitOutcome::Written { dest: d, .. } => {
                    assert_eq!(std::fs::read(&d).unwrap(), f.bytes, "{name}");
                }
                other => panic!("{name}: {other:?}"),
            }
        }
        assert!(stale_temp_files(&f.out).is_empty());
    }

    #[test]
    fn the_temp_name_is_recognisable_so_a_crashed_run_can_be_swept() {
        let f = fixture(600_000);
        let dest = f.out.join("a.jpg");
        // A sink that fails immediately leaves the temp file in place only until the
        // guard drops; what this pins is the *name*, which the sweeper matches on.
        let created = Arc::new(AtomicU64::new(0));
        let factory = FakeSinkFactory {
            limit: 0,
            kind: io::ErrorKind::StorageFull,
            created: created.clone(),
        };
        assert!(commit(
            &request(&f, &dest, CollisionPolicy::Skip),
            &factory,
            &never()
        )
        .is_err());
        // Cleaned up by the guard…
        assert!(stale_temp_files(&f.out).is_empty());
        // …and a file that *was* left behind (by a killed process) is found by the sweeper.
        let orphan = f.out.join(format!("{TEMP_PREFIX}deadbeef"));
        std::fs::write(&orphan, b"partial").unwrap();
        assert_eq!(stale_temp_files(&f.out), vec![orphan]);
    }
}
