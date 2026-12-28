//! Incremental, cancellable directory scanning.
//!
//! # Why this does not decode anything
//!
//! Adding a folder of 20 000 camera files must put a usable list on screen in under a
//! second. Decoding — or even fully parsing — each file to decide whether it belongs in the
//! queue would take minutes and megabytes per file. So the scan reads **at most the first
//! [`SNIFF_BYTES`] bytes** of a candidate and matches a magic-number signature. Real
//! inspection (dimensions, bit depth, frames, colour) happens later, per item, in a worker,
//! and thumbnails are rendered on demand. The queue therefore shows file name, size and
//! modification time immediately and fills in the rest as the user looks at things.
//!
//! A file whose extension we recognise but whose signature we do not is still queued: the
//! signature list is a fast filter, not the format decision, and the worker's inspection is
//! the authority. What the signature check buys is rejecting the `.txt`, `.zip` and `.exe`
//! files that share a folder with the photographs.
//!
//! # Incremental delivery
//!
//! Items are emitted in batches of [`BATCH_SIZE`] on the `scan://event` channel, with a
//! progress event carrying counters, and exactly one `Finished` event whether the scan
//! completed, was cancelled or hit an error. The cancellation flag is checked once per
//! directory entry, so cancelling a scan of a network share stops within one file.

use do_types::queue::{QueueItem, ScanEvent};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::SystemTime;

/// Items per `ScanEvent::Found` batch.
pub const BATCH_SIZE: usize = 200;

/// Bytes read from the head of a candidate file to check its signature.
pub const SNIFF_BYTES: usize = 32;

/// Directory-recursion limit. A symlink loop is already excluded by the symlink policy, but
/// a deeply nested tree (or a mount cycle) must still terminate.
pub const MAX_DEPTH: usize = 64;

/// Extensions the queue accepts, lower-case, without the dot.
///
/// This mirrors `do_types::Format::extensions()` for every format the application can
/// *read*, plus the RAW extensions that only some builds can develop — a RAW file the
/// engine cannot open is better queued and reported per item than silently omitted from a
/// folder the user added.
pub const KNOWN_EXTENSIONS: &[&str] = &[
    // still images
    "jpg", "jpeg", "jpe", "jfif", "png", "apng", "webp", "avif", "jxl", "tif", "tiff", "heif",
    "heic", "hif", "gif", "bmp", "dib", "ico", "cur", "qoi", "svg", "svgz", "psd", "psb", "exr",
    "jp2", "j2k", "jpf", "jpx", "pbm", "pgm", "ppm", "pnm", "pfm", "pam", "tga", "icb", "vda",
    "vst", // camera raw
    "dng", "cr2", "cr3", "nef", "nrw", "arw", "srf", "sr2", "raf", "orf", "rw2", "pef", "srw",
    "raw", "rwl", "iiq", "3fr", "erf", "mef", "mos", "x3f",
];

/// Magic-number signatures, checked against the first [`SNIFF_BYTES`] bytes.
///
/// `(offset, bytes)` — a file matches if the bytes appear at the offset. Containers whose
/// signature sits after a length field (ISO-BMFF: AVIF, HEIF) are matched on the `ftyp` box
/// tag at offset 4 rather than the brand, because the brand list is long and the worker
/// decides the real format anyway.
const SIGNATURES: &[(usize, &[u8])] = &[
    (0, b"\xFF\xD8\xFF"),             // JPEG
    (0, b"\x89PNG\r\n\x1a\n"),        // PNG / APNG
    (0, b"RIFF"),                     // WebP (RIFF….WEBP)
    (4, b"ftyp"),                     // AVIF / HEIF / other ISO-BMFF
    (0, b"\xFF\x0A"),                 // JPEG XL, raw codestream
    (0, b"\0\0\0\x0CJXL \r\n\x87\n"), // JPEG XL, container
    (0, b"II*\0"),                    // TIFF little-endian (also CR2/NEF/ARW/DNG)
    (0, b"MM\0*"),                    // TIFF big-endian
    (0, b"II\x2b\0"),                 // BigTIFF little-endian
    (0, b"MM\0\x2b"),                 // BigTIFF big-endian
    (0, b"GIF87a"),                   // GIF
    (0, b"GIF89a"),                   // GIF
    (0, b"BM"),                       // BMP
    (0, b"\0\0\x01\0"),               // ICO
    (0, b"\0\0\x02\0"),               // CUR
    (0, b"qoif"),                     // QOI
    (0, b"8BPS"),                     // PSD / PSB
    (0, b"\x76\x2F\x31\x01"),         // OpenEXR
    (0, b"\0\0\0\x0CjP  "),           // JPEG 2000 (JP2 signature box)
    (0, b"\xFF\x4F\xFF\x51"),         // JPEG 2000 raw codestream
    (0, b"P1"),                       // PNM family
    (0, b"P2"),
    (0, b"P3"),
    (0, b"P4"),
    (0, b"P5"),
    (0, b"P6"),
    (0, b"P7"),
    (0, b"PF"),
    (0, b"Pf"),
    (0, b"<?xml"),    // SVG (XML declaration)
    (0, b"<svg"),     // SVG (bare root element)
    (0, b"\x1f\x8b"), // SVGZ (gzip)
    (0, b"FUJIFILM"), // RAF
    (0, b"IIRO"),     // ORF (little-endian variant)
    (0, b"IIRS"),     // ORF
    (0, b"FOVb"),     // X3F
    (0, b"ftypcrx "), // CR3 (offset-0 variant seen in some writers)
];

/// True if the head bytes match a signature we recognise.
pub fn signature_matches(head: &[u8]) -> bool {
    SIGNATURES.iter().any(|(offset, sig)| {
        head.len() >= offset + sig.len() && &head[*offset..*offset + sig.len()] == *sig
    })
}

/// True if the extension is one the queue accepts.
pub fn extension_is_known(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            let lower = e.to_ascii_lowercase();
            KNOWN_EXTENSIONS.contains(&lower.as_str())
        })
        .unwrap_or(false)
}

/// Read up to [`SNIFF_BYTES`] from the head of a file.
fn sniff(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut f = std::fs::File::open(path)?;
    let mut buf = [0u8; SNIFF_BYTES];
    let n = f.read(&mut buf)?;
    Ok(buf[..n].to_vec())
}

/// Decide whether a file belongs in the queue, reading only its head.
///
/// Extension **and** signature are both consulted, and either one alone is enough:
///
/// * a `.jpg` whose head we cannot read is still queued (the worker will report why), and
/// * a file with no extension but a PNG signature is queued too, because cameras and
///   scanners produce those.
///
/// A file that matches neither is skipped silently. That is the only silent skip in the
/// whole scan, and it is what keeps `Thumbs.db`, `.DS_Store` and a folder of ZIPs out.
pub fn is_candidate(path: &Path) -> bool {
    let by_extension = extension_is_known(path);
    match sniff(path) {
        Ok(head) if signature_matches(&head) => true,
        // Unreadable head: trust the extension and let the worker produce the real error.
        Err(_) => by_extension,
        Ok(_) => by_extension,
    }
}

fn mtime_ms(md: &std::fs::Metadata) -> u64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// A file the scan found and wants the caller to register.
pub struct Found {
    /// Canonical-ish path as walked (the caller authorises and canonicalises it).
    pub path: PathBuf,
    /// Size at scan time.
    pub size: u64,
    /// Modification time at scan time.
    pub mtime_ms: u64,
}

/// Running counters, reported in `ScanEvent::Progress`.
#[derive(Debug, Default, Clone, Copy)]
pub struct ScanCounters {
    /// Files examined (candidates and non-candidates alike).
    pub scanned: u64,
    /// Candidates skipped because the same file is already queued.
    pub skipped_duplicates: u64,
    /// Directory or file errors encountered.
    pub errors: u64,
}

/// Everything one scan needs.
pub struct ScanRequest {
    /// Scan id, echoed in every event.
    pub scan_id: String,
    /// Roots to walk, already authorised.
    pub roots: Vec<(String, PathBuf)>,
    /// Descend into subdirectories.
    pub recursive: bool,
    /// Follow directory symlinks. Off by default: a symlink to `/` turns a folder scan into
    /// a whole-disk scan, and a symlink into a system directory turns it into a privacy
    /// problem. When on, the walk still terminates via [`MAX_DEPTH`].
    pub follow_symlinks: bool,
    /// Cancellation flag, checked once per entry.
    pub cancel: Arc<AtomicBool>,
}

/// Walk the roots, calling `on_batch` with each bounded batch of candidates and
/// `on_progress` with the counters, and returning the final counters.
///
/// `on_batch` returns the [`QueueItem`]s that were actually added, which is what lets the
/// caller do de-duplication and authorisation (both of which need the registry) while the
/// walk itself stays free of application state.
pub fn walk<B, P>(req: &ScanRequest, mut on_batch: B, mut on_progress: P) -> ScanCounters
where
    B: FnMut(&str, Vec<Found>) -> (Vec<QueueItem>, u64),
    P: FnMut(ScanCounters),
{
    let mut counters = ScanCounters::default();
    let mut batch: Vec<Found> = Vec::with_capacity(BATCH_SIZE);
    let mut batch_root = String::new();

    for (root_handle, root) in &req.roots {
        if req.cancel.load(Ordering::SeqCst) {
            break;
        }
        // A root that is itself a file is a single-item scan; the picker and the
        // drag-and-drop handler both produce those.
        if root.is_file() {
            if let Ok(md) = std::fs::metadata(root) {
                counters.scanned += 1;
                if is_candidate(root) {
                    batch.push(Found {
                        path: root.clone(),
                        size: md.len(),
                        mtime_ms: mtime_ms(&md),
                    });
                }
            }
            flush(&mut batch, root_handle, &mut on_batch, &mut counters);
            on_progress(counters);
            continue;
        }

        if !batch.is_empty() && batch_root != *root_handle {
            flush(&mut batch, &batch_root, &mut on_batch, &mut counters);
        }
        batch_root = root_handle.clone();

        let mut walker = walkdir::WalkDir::new(root)
            .follow_links(req.follow_symlinks)
            .max_depth(if req.recursive { MAX_DEPTH } else { 1 })
            .into_iter();

        loop {
            if req.cancel.load(Ordering::SeqCst) {
                break;
            }
            let Some(entry) = walker.next() else { break };
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    counters.errors += 1;
                    tracing::debug!(error = %e, "a directory entry could not be read");
                    continue;
                }
            };

            if entry.file_type().is_dir() {
                // A symlinked directory is skipped entirely unless the user opted in; this
                // is the check that stops a link to `/` from becoming a whole-disk scan.
                if !req.follow_symlinks && entry.path_is_symlink() {
                    walker.skip_current_dir();
                }
                continue;
            }
            if !req.follow_symlinks && entry.path_is_symlink() {
                continue;
            }
            counters.scanned += 1;

            let md = match entry.metadata() {
                Ok(m) => m,
                Err(_) => {
                    counters.errors += 1;
                    continue;
                }
            };
            if !is_candidate(entry.path()) {
                continue;
            }
            batch.push(Found {
                path: entry.path().to_path_buf(),
                size: md.len(),
                mtime_ms: mtime_ms(&md),
            });
            if batch.len() >= BATCH_SIZE {
                flush(&mut batch, root_handle, &mut on_batch, &mut counters);
                on_progress(counters);
            }
        }
        flush(&mut batch, root_handle, &mut on_batch, &mut counters);
        on_progress(counters);
    }
    counters
}

fn flush<B>(
    batch: &mut Vec<Found>,
    root_handle: &str,
    on_batch: &mut B,
    counters: &mut ScanCounters,
) where
    B: FnMut(&str, Vec<Found>) -> (Vec<QueueItem>, u64),
{
    if batch.is_empty() {
        return;
    }
    let taken = std::mem::take(batch);
    let (_added, duplicates) = on_batch(root_handle, taken);
    counters.skipped_duplicates += duplicates;
}

/// Build the `Found` event for a batch of items.
pub fn found_event(scan_id: &str, items: Vec<QueueItem>) -> ScanEvent {
    ScanEvent::Found {
        scan_id: scan_id.to_string(),
        items,
    }
}

/// Build the `Progress` event from counters.
pub fn progress_event(scan_id: &str, c: ScanCounters) -> ScanEvent {
    ScanEvent::Progress {
        scan_id: scan_id.to_string(),
        scanned: c.scanned,
        skipped_duplicates: c.skipped_duplicates,
        errors: c.errors,
    }
}

/// Build the terminal event.
pub fn finished_event(scan_id: &str, canceled: bool) -> ScanEvent {
    ScanEvent::Finished {
        scan_id: scan_id.to_string(),
        canceled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    #[test]
    fn signatures_recognise_the_formats_we_read() {
        assert!(signature_matches(b"\xFF\xD8\xFF\xE0extra"));
        assert!(signature_matches(b"\x89PNG\r\n\x1a\n"));
        assert!(signature_matches(b"\0\0\0\x20ftypavif"));
        assert!(signature_matches(b"RIFF\0\0\0\0WEBP"));
        assert!(signature_matches(b"GIF89a"));
        assert!(signature_matches(b"II*\0"));
        assert!(!signature_matches(b"PK\x03\x04"));
        assert!(!signature_matches(b"MZ\x90\0"));
        assert!(!signature_matches(b""));
    }

    #[test]
    fn a_zip_named_png_is_still_queued_but_a_zip_named_zip_is_not() {
        let d = tempfile::tempdir().unwrap();
        // Extension wins even when the signature disagrees: the worker gives the real
        // error, which is more useful than a file vanishing from a folder the user added.
        let lying = write(d.path(), "a.png", b"PK\x03\x04not a png at all");
        assert!(is_candidate(&lying));
        // Neither extension nor signature: skipped.
        let archive = write(d.path(), "b.zip", b"PK\x03\x04");
        assert!(!is_candidate(&archive));
        // Signature alone is enough, with no extension at all.
        let headless = write(d.path(), "scan0001", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR");
        assert!(is_candidate(&headless));
    }

    #[test]
    fn a_non_recursive_scan_stays_in_the_top_directory() {
        let d = tempfile::tempdir().unwrap();
        write(d.path(), "top.png", b"\x89PNG\r\n\x1a\n");
        let sub = d.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        write(&sub, "deep.png", b"\x89PNG\r\n\x1a\n");

        for (recursive, expected) in [(false, 1usize), (true, 2)] {
            let req = ScanRequest {
                scan_id: "s".into(),
                roots: vec![("root".into(), d.path().to_path_buf())],
                recursive,
                follow_symlinks: false,
                cancel: Arc::new(AtomicBool::new(false)),
            };
            let mut names = Vec::new();
            walk(
                &req,
                |_root, found| {
                    for f in &found {
                        names.push(f.path.file_name().unwrap().to_string_lossy().into_owned());
                    }
                    (Vec::new(), 0)
                },
                |_| {},
            );
            assert_eq!(names.len(), expected, "recursive={recursive}: {names:?}");
        }
    }

    #[test]
    fn cancellation_stops_the_walk_and_reports_partial_counters() {
        let d = tempfile::tempdir().unwrap();
        for i in 0..500 {
            write(d.path(), &format!("f{i}.png"), b"\x89PNG\r\n\x1a\n");
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let req = ScanRequest {
            scan_id: "s".into(),
            roots: vec![("root".into(), d.path().to_path_buf())],
            recursive: true,
            follow_symlinks: false,
            cancel: cancel.clone(),
        };
        // Cancel as soon as the first batch is delivered.
        let c = walk(
            &req,
            |_root, found| {
                cancel.store(true, Ordering::SeqCst);
                (Vec::new(), found.len() as u64)
            },
            |_| {},
        );
        assert!(c.scanned < 500, "the walk did not stop early: {c:?}");
        assert!(c.scanned >= BATCH_SIZE as u64, "{c:?}");
    }

    #[test]
    fn a_single_file_root_produces_exactly_that_file() {
        let d = tempfile::tempdir().unwrap();
        let f = write(d.path(), "only.png", b"\x89PNG\r\n\x1a\n");
        let req = ScanRequest {
            scan_id: "s".into(),
            roots: vec![("root".into(), f.clone())],
            recursive: true,
            follow_symlinks: false,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        let mut seen = Vec::new();
        let c = walk(
            &req,
            |_r, found| {
                seen.extend(found.into_iter().map(|f| f.path));
                (Vec::new(), 0)
            },
            |_| {},
        );
        assert_eq!(seen, vec![f]);
        assert_eq!(c.scanned, 1);
    }

    #[test]
    fn duplicate_counts_come_from_the_caller_and_reach_the_counters() {
        let d = tempfile::tempdir().unwrap();
        for i in 0..3 {
            write(d.path(), &format!("x{i}.png"), b"\x89PNG\r\n\x1a\n");
        }
        let req = ScanRequest {
            scan_id: "s".into(),
            roots: vec![("root".into(), d.path().to_path_buf())],
            recursive: false,
            follow_symlinks: false,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        let c = walk(&req, |_r, found| (Vec::new(), found.len() as u64), |_| {});
        assert_eq!(c.skipped_duplicates, 3);
        assert_eq!(c.errors, 0);
    }
}
