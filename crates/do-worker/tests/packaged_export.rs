//! Export one image to every writable format through a worker process, then inspect each result.
//!
//! By default this uses the worker and native bundle of this build. To check an *installed*
//! application instead, point it at the packaged files:
//!
//! ```text
//! DO_PACKAGED_WORKER=<install dir>/do-worker  DO_PACKAGED_NATIVE=<install dir>/native \
//!     cargo test -p do-worker --test packaged_export -- --nocapture
//! ```
//!
//! The worker is started with a minimal environment, so it can only use engines from the
//! directory it was given.

use do_protocol::{read_frame, write_frame, Frame, Request, RequestFrame, Response};
use do_types::params::EncodeParams;
use do_types::settings::{ExportSettings, ProtectionMasks};
use do_types::Format;
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};

const FORMATS: [Format; 13] = [
    Format::Jpeg,
    Format::Png,
    Format::Apng,
    Format::Webp,
    Format::Avif,
    Format::Jxl,
    Format::Tiff,
    Format::Heif,
    Format::Gif,
    Format::Bmp,
    Format::Ico,
    Format::Qoi,
    Format::Pnm,
];

fn ask(
    to: &mut BufWriter<ChildStdin>,
    from: &mut BufReader<ChildStdout>,
    request_id: u64,
    request: Request,
) -> Response {
    write_frame(
        to,
        &Frame::Request(RequestFrame {
            request_id,
            request,
        }),
    )
    .expect("write request");
    loop {
        match read_frame(from).expect("read frame") {
            Some(Frame::Response(r)) if matches!(r.response, Response::Progress { .. }) => {}
            Some(Frame::Response(r)) => return r.response,
            Some(Frame::Hello(_)) => {}
            other => panic!("unexpected frame: {other:?}"),
        }
    }
}

#[test]
fn every_writable_format_exports_and_reads_back() {
    let packaged = std::env::var_os("DO_PACKAGED_WORKER").map(PathBuf::from);
    let worker = packaged
        .clone()
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_do-worker")));
    let native = match (std::env::var_os("DO_PACKAGED_NATIVE"), &packaged) {
        (Some(dir), _) => PathBuf::from(dir),
        (None, Some(_)) => panic!("DO_PACKAGED_WORKER needs DO_PACKAGED_NATIVE as well"),
        (None, None) => match do_vips::default_native_bin_dir().filter(|p| p.is_dir()) {
            Some(dir) => dir,
            None => {
                eprintln!("SKIPPED: no native bundle; run scripts/fetch-native");
                return;
            }
        },
    };
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join("fixtures/generated");
    let scratch = tempfile::tempdir().unwrap();

    let mut command = Command::new(&worker);
    command
        .arg("--scratch")
        .arg(scratch.path())
        .arg("--native")
        .arg(&native)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    // Windows processes cannot start without these; Unix helpers need a temp directory at most.
    for key in ["SystemRoot", "TEMP", "TMP", "TMPDIR", "HOME"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    let mut child = command.spawn().expect("start the worker");
    let mut to = BufWriter::new(child.stdin.take().unwrap());
    let mut from = BufReader::new(child.stdout.take().unwrap());

    let mut id = 0;
    let mut failures = Vec::new();
    for format in FORMATS {
        // ICO holds at most 256x256.
        let source = fixtures.join(match format {
            Format::Ico => "odd_33x17_rgb.png",
            _ => "photo_synthetic_1024x768.png",
        });
        let settings = ExportSettings {
            encode: EncodeParams::default_for(format).expect("a writable format has defaults"),
            ..ExportSettings::default()
        };
        id += 1;
        let export = Request::Export {
            path: source.display().to_string(),
            settings,
            masks: ProtectionMasks::default(),
            frame: None,
            reuse_cache_key: None,
        };
        let artifact = match ask(&mut to, &mut from, id, export) {
            Response::Exported { artifact, .. } => artifact,
            other => {
                failures.push(format!("{format:?}: export answered {other:?}"));
                continue;
            }
        };
        id += 1;
        let path = scratch.path().join(&artifact.rel_path);
        let inspect = Request::Inspect {
            path: path.display().to_string(),
        };
        match ask(&mut to, &mut from, id, inspect) {
            Response::Inspected(info) if info.format == format => {
                println!("{format:?}: {} bytes", artifact.bytes);
            }
            other => failures.push(format!("{format:?}: inspect answered {other:?}")),
        }
    }

    // The decoders that only libvips provides.
    for name in [
        "jp2_rgb.jp2",
        "cmyk_photo.tif",
        "psd_composite_rgba.psd",
        "heic_10bit_444_q80.heic",
    ] {
        id += 1;
        let decode = Request::Decode {
            path: fixtures.join(name).display().to_string(),
            frame: 0,
            max_edge: None,
        };
        match ask(&mut to, &mut from, id, decode) {
            Response::Decoded(_) => println!("decoded {name}"),
            other => failures.push(format!("{name}: decode answered {other:?}")),
        }
    }

    drop(to);
    let _ = child.wait();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
