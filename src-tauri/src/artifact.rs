//! The `do-artifact://` custom protocol.
//!
//! Preview pixels, difference maps and thumbnails are *large*. Returning them through the
//! IPC channel would mean base64 inside a JSON string: about 1.33× the bytes, a full copy
//! in the serializer, another in the JSON parser, and a third when the page turns it back
//! into binary — for a 4K RGBA preview that is roughly 33 MB of string per slider move.
//! Instead the worker writes the bytes into the session scratch directory, the app
//! registers the file under an opaque handle, and the page fetches
//! `do-artifact://localhost/<handle>`, which the webview streams like any other resource
//! and can cache and decode off the main thread.
//!
//! # What this handler will serve
//!
//! Exactly one thing: a file that is currently in [`ArtifactRegistry`], which can only
//! contain files that were verified to live inside this session's scratch directory. There
//! is no path in the URL — only a handle — so there is nothing to traverse. An unknown
//! handle is a 404; a handle whose file has since been deleted is a 410.
//!
//! # Why this responds with CORS headers
//!
//! The page and this scheme are **different origins**. Tauri rewrites custom schemes to
//! `http://<scheme>.localhost` on Windows, so the document at `http://tauri.localhost`
//! (or `http://localhost:1420` under the dev server) fetching
//! `http://do-artifact.localhost/<handle>` is a cross-origin request. An `<img src>` would
//! not care, but the frontend resolver uses `fetch` + `createImageBitmap`, which does: the
//! response is discarded with an opaque "Failed to fetch" unless it carries
//! `Access-Control-Allow-Origin`. That was exactly the symptom before these headers
//! existed — every preview and thumbnail failed to load with no diagnostic.
//!
//! Echoing the request's `Origin` is safe here because this scheme is **only reachable
//! from inside the webview**: it is a custom scheme handled in-process, not a socket
//! anything else on the machine can connect to. The CSP in `tauri.conf.json` independently
//! restricts which origins the page may fetch from.
//!
//! # Range support
//!
//! Tiled viewers ask for byte ranges of a large sample buffer rather than the whole thing,
//! and `<video>`/`<audio>`-style progressive loading requires it. A single
//! `bytes=start-end` range is honoured with `206 Partial Content`; multi-range requests are
//! answered with the whole entity (a legal response, and far simpler than multipart).
//!
//! [`ArtifactRegistry`]: crate::state::ArtifactRegistry

use crate::state::AppState;
use std::io::{Read, Seek, SeekFrom};
use tauri::http::{header, Request, Response, StatusCode};
use tauri::{Manager, UriSchemeContext, Wry};

/// The scheme name registered with the webview.
pub const SCHEME: &str = "do-artifact";

/// Largest single response this handler will produce (a whole 8K RGBA16 buffer is well
/// inside it; anything larger is a bug, not a preview).
pub const MAX_RESPONSE_BYTES: u64 = 512 * 1024 * 1024;

/// Headers the page needs to be *allowed to read* the response.
///
/// `Access-Control-Expose-Headers` matters as much as the allow-origin: without it a
/// cross-origin `fetch` can read the body but sees none of the `X-DO-*` geometry, which is
/// the diagnostic the sample-buffer contract promises.
const EXPOSED_HEADERS: &str = "Content-Length, Content-Range, Accept-Ranges, \
     X-DO-Width, X-DO-Height, X-DO-Channels, X-DO-Format, X-DO-Stride";

/// The origin to allow, echoed from the request. `*` when the caller sent none.
fn allow_origin(request: &Request<Vec<u8>>) -> String {
    request
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .filter(|o| !o.is_empty() && *o != "null")
        .map(str::to_string)
        .unwrap_or_else(|| "*".to_string())
}

fn error(status: StatusCode, message: &str, origin: &str) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        // Even the failures have to be readable by the page, or a 404 arrives as an
        // indistinguishable network error and the UI cannot say what went wrong.
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin)
        .body(message.as_bytes().to_vec())
        .expect("static error response")
}

/// The handle is the entire path component of the URL.
fn handle_from(request: &Request<Vec<u8>>) -> Option<String> {
    let path = request.uri().path().trim_start_matches('/');
    let handle = path.split('/').next().unwrap_or("");
    if handle.is_empty() || !handle.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    Some(handle.to_string())
}

/// Parse a single `bytes=first-last` range against a known entity length.
///
/// Returns `None` for a header this handler declines to honour (multi-range, unsupported
/// unit, or a syntactically valid range that is unsatisfiable), leaving the caller to send
/// the whole entity or a 416 as appropriate.
fn parse_range(value: &str, len: u64) -> Option<(u64, u64)> {
    let spec = value.strip_prefix("bytes=")?.trim();
    if spec.contains(',') {
        return None; // multi-range: answered with the full entity instead
    }
    let (first, last) = spec.split_once('-')?;
    let (start, end) = match (first.trim(), last.trim()) {
        ("", "") => return None,
        // `bytes=-N`: the final N bytes.
        ("", n) => {
            let n: u64 = n.parse().ok()?;
            if n == 0 {
                return None;
            }
            (len.saturating_sub(n), len - 1)
        }
        // `bytes=N-`: from N to the end.
        (s, "") => {
            let s: u64 = s.parse().ok()?;
            (s, len.saturating_sub(1))
        }
        (s, e) => {
            let s: u64 = s.parse().ok()?;
            let e: u64 = e.parse().ok()?;
            (s, e.min(len.saturating_sub(1)))
        }
    };
    if len == 0 || start > end || start >= len {
        return None;
    }
    Some((start, end))
}

/// Read `[start, end]` inclusive from a file.
fn read_range(path: &std::path::Path, start: u64, end: u64) -> std::io::Result<Vec<u8>> {
    let mut f = std::fs::File::open(path)?;
    f.seek(SeekFrom::Start(start))?;
    let len = (end - start + 1) as usize;
    let mut buf = vec![0u8; len];
    let mut read = 0;
    while read < len {
        match f.read(&mut buf[read..])? {
            0 => break,
            n => read += n,
        }
    }
    buf.truncate(read);
    Ok(buf)
}

/// Serve one artifact request. Registered in `lib.rs` via
/// `register_uri_scheme_protocol(SCHEME, …)`.
pub fn handle(ctx: UriSchemeContext<'_, Wry>, request: Request<Vec<u8>>) -> Response<Vec<u8>> {
    let origin = allow_origin(&request);

    // Only GET and HEAD serve bytes: this protocol is a read-only view of the scratch
    // directory. OPTIONS is answered for the sake of a `fetch` that sends a `Range`
    // header, which is not CORS-safelisted in every engine and therefore preflighted.
    let method = request.method().as_str().to_ascii_uppercase();
    if method == "OPTIONS" {
        return Response::builder()
            .status(StatusCode::NO_CONTENT)
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, &origin)
            .header(header::ACCESS_CONTROL_ALLOW_METHODS, "GET, HEAD, OPTIONS")
            .header(header::ACCESS_CONTROL_ALLOW_HEADERS, "Range")
            .header(header::ACCESS_CONTROL_EXPOSE_HEADERS, EXPOSED_HEADERS)
            .header(header::ACCESS_CONTROL_MAX_AGE, "86400")
            .body(Vec::new())
            .unwrap_or_else(|_| {
                error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "response build failed",
                    &origin,
                )
            });
    }
    if method != "GET" && method != "HEAD" {
        return error(
            StatusCode::METHOD_NOT_ALLOWED,
            "artifacts are read-only",
            &origin,
        );
    }

    let Some(state) = ctx.app_handle().try_state::<AppState>() else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "the application is still starting",
            &origin,
        );
    };
    let Some(handle) = handle_from(&request) else {
        return error(
            StatusCode::BAD_REQUEST,
            "malformed artifact handle",
            &origin,
        );
    };
    let Some(artifact) = state.artifacts.read().get(&handle) else {
        return error(StatusCode::NOT_FOUND, "no such artifact", &origin);
    };

    let len = match std::fs::metadata(&artifact.path) {
        Ok(m) => m.len(),
        Err(_) => {
            return error(
                StatusCode::GONE,
                "that artifact has been superseded and its file removed",
                &origin,
            )
        }
    };
    if len > MAX_RESPONSE_BYTES {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "artifact is implausibly large",
            &origin,
        );
    }

    // Artifact handles are single-use-ish and never reused for different bytes, so the
    // content is immutable for the lifetime of the handle and may be cached hard. It never
    // leaves the machine, so `no-store` would only cost re-reads.
    let mut base = Response::builder()
        .header(header::CONTENT_TYPE, artifact.content_type.clone())
        .header(header::ACCEPT_RANGES, "bytes")
        .header(
            header::CACHE_CONTROL,
            "private, max-age=31536000, immutable",
        )
        // The page fetches these from a *different* origin (see the module docs), so the
        // allow-origin and the expose-headers list are both required, and the resource
        // policy has to permit the cross-origin read rather than forbid it.
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, &origin)
        .header(header::ACCESS_CONTROL_EXPOSE_HEADERS, EXPOSED_HEADERS)
        .header("Cross-Origin-Resource-Policy", "cross-origin")
        .header("X-Content-Type-Options", "nosniff");

    // A raw sample block is meaningless without its geometry. The authoritative copy is
    // the `PixelBufferDesc` in the command/event result — `src/ipc/artifacts.ts` says so
    // explicitly — and these headers are the same values echoed for diagnostics, so a
    // buffer fetched in a browser devtools panel can still be identified.
    if let Some(g) = &artifact.geometry {
        base = base
            .header("X-DO-Width", g.width.to_string())
            .header("X-DO-Height", g.height.to_string())
            .header("X-DO-Channels", g.channels.to_string())
            .header("X-DO-Format", g.format)
            .header("X-DO-Stride", g.stride.to_string());
    }

    let range_header = request
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    if method == "HEAD" {
        return base
            .status(StatusCode::OK)
            .header(header::CONTENT_LENGTH, len.to_string())
            .body(Vec::new())
            .unwrap_or_else(|_| {
                error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "response build failed",
                    &origin,
                )
            });
    }

    if let Some(raw) = range_header {
        if let Some((start, end)) = parse_range(&raw, len) {
            return match read_range(&artifact.path, start, end) {
                Ok(body) => base
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{len}"))
                    .header(header::CONTENT_LENGTH, body.len().to_string())
                    .body(body)
                    .unwrap_or_else(|_| {
                        error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "response build failed",
                            &origin,
                        )
                    }),
                Err(e) => {
                    tracing::warn!(path = %artifact.path.display(), error = %e, "artifact range read failed");
                    error(StatusCode::GONE, "that artifact could not be read", &origin)
                }
            };
        }
        // A `bytes=` header we understood but that cannot be satisfied gets a 416 so the
        // caller learns the entity length instead of silently receiving the wrong bytes.
        if raw.starts_with("bytes=") && !raw.contains(',') && len > 0 {
            return Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{len}"))
                .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, &origin)
                .body(Vec::new())
                .unwrap_or_else(|_| {
                    error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "response build failed",
                        &origin,
                    )
                });
        }
        // Anything else (multi-range, another unit): fall through to the whole entity.
    }

    match std::fs::read(&artifact.path) {
        Ok(body) => base
            .status(StatusCode::OK)
            .header(header::CONTENT_LENGTH, body.len().to_string())
            .body(body)
            .unwrap_or_else(|_| {
                error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "response build failed",
                    &origin,
                )
            }),
        Err(e) => {
            tracing::warn!(path = %artifact.path.display(), error = %e, "artifact read failed");
            error(StatusCode::GONE, "that artifact could not be read", &origin)
        }
    }
}

/// MIME type for an artifact this application produces. Unknown kinds are
/// `application/octet-stream`: guessing from the bytes would be sniffing, which is exactly
/// what `X-Content-Type-Options: nosniff` above is there to prevent.
pub fn content_type_for(kind: ArtifactKind) -> &'static str {
    match kind {
        ArtifactKind::Png => "image/png",
        ArtifactKind::Jpeg => "image/jpeg",
        ArtifactKind::Json => "application/json",
        ArtifactKind::RawSamples | ArtifactKind::Encoded => "application/octet-stream",
    }
}

/// What an artifact holds. Encoded outputs keep `application/octet-stream` deliberately:
/// the page must not render a candidate output as an image, because the whole point of the
/// preview is that the *decoded* comparison came from the worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactKind {
    /// A PNG the app encoded (thumbnails).
    Png,
    /// A JPEG the app encoded.
    Jpeg,
    /// A JSON sidecar or report.
    Json,
    /// A raw sample buffer described by a `PixelBufferDesc`.
    RawSamples,
    /// An encoded candidate output, for byte counting only.
    Encoded,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_are_parsed_the_way_rfc_9110_describes() {
        assert_eq!(parse_range("bytes=0-99", 1000), Some((0, 99)));
        assert_eq!(parse_range("bytes=100-", 1000), Some((100, 999)));
        assert_eq!(parse_range("bytes=-100", 1000), Some((900, 999)));
        // An end past the entity is clamped, not rejected.
        assert_eq!(parse_range("bytes=990-5000", 1000), Some((990, 999)));
        // Whole-entity fallbacks.
        assert_eq!(parse_range("bytes=0-0,10-20", 1000), None);
        assert_eq!(parse_range("items=0-10", 1000), None);
        // Unsatisfiable.
        assert_eq!(parse_range("bytes=1000-1010", 1000), None);
        assert_eq!(parse_range("bytes=5-4", 1000), None);
        assert_eq!(parse_range("bytes=0-10", 0), None);
        assert_eq!(parse_range("bytes=-0", 1000), None);
    }

    #[test]
    fn a_one_byte_entity_still_ranges() {
        assert_eq!(parse_range("bytes=0-0", 1), Some((0, 0)));
        assert_eq!(parse_range("bytes=-1", 1), Some((0, 0)));
    }

    #[test]
    fn only_opaque_alphanumeric_handles_are_accepted() {
        // The handle is a UUID simple form; anything with a separator, a dot or a percent
        // escape is refused before it can reach the registry.
        for bad in ["", "../secret", "a/b", "a.b", "a%2e%2e", "a-b"] {
            let req = Request::builder()
                .uri(format!("http://do-artifact.localhost/{bad}"))
                .body(Vec::new())
                .unwrap();
            // `a/b` truncates to `a`, which is a well-formed (if unknown) handle; the
            // others must not produce one at all.
            let got = handle_from(&req);
            if bad == "a/b" {
                assert_eq!(got.as_deref(), Some("a"));
            } else {
                assert!(got.is_none(), "{bad} produced {got:?}");
            }
        }
        let req = Request::builder()
            .uri("http://do-artifact.localhost/0123456789abcdef")
            .body(Vec::new())
            .unwrap();
        assert_eq!(handle_from(&req).as_deref(), Some("0123456789abcdef"));
    }

    #[test]
    fn reading_a_range_returns_exactly_those_bytes() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.bin");
        std::fs::write(&p, (0u8..=255).collect::<Vec<u8>>()).unwrap();
        assert_eq!(read_range(&p, 0, 3).unwrap(), vec![0, 1, 2, 3]);
        assert_eq!(read_range(&p, 253, 255).unwrap(), vec![253, 254, 255]);
    }
}
