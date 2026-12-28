//! Worker protocol.
//!
//! Framing: every message is `u32 little-endian length` + UTF-8 JSON of a
//! [`Frame`]. The first frame in each direction is a [`Hello`]; both sides check
//! `PROTOCOL_VERSION` and refuse to continue on mismatch (`ProtocolError`).
//!
//! Pixel data never travels inside frames. Workers write raw sample buffers or
//! encoded artifacts into the scratch directory handed to them at startup and
//! return an [`ArtifactRef`]; the app maps refs to opaque handles for the UI.
//!
//! Cancellation: the app sends `Cancel { request_id }`; workers check a flag at
//! codec-defined checkpoints and answer `Canceled`. If the worker does not
//! acknowledge within the grace period the app terminates the process (this is
//! the documented "terminate managed workers when needed" path; partial temp
//! files are cleaned by the app because it owns the scratch directory).
//!
//! Security boundary (documented, not an OS sandbox): the worker is a separate
//! process spawned with an exact executable path and argument array; it only
//! receives paths the app already authorised. A worker crash cannot take the UI
//! down, but a compromised worker has the same OS privileges as the app.

#![forbid(unsafe_code)]

use do_types::error::{DoError, ErrorCode};
use do_types::inspect::ImageInfo;
use do_types::job::{Progress, Stage};
use do_types::metrics::{MetricsRequest, MetricsResult};
use do_types::preview::{PixelBufferDesc, PreviewRequest, PreviewResult};
use do_types::settings::{ChangeSummary, ExportSettings, ProtectionMasks};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

/// Bump on any incompatible change to the frame schema.
pub const PROTOCOL_VERSION: u32 = 1;

/// Maximum accepted frame size (JSON only; pixels go through artifacts).
pub const MAX_FRAME_BYTES: u32 = 16 * 1024 * 1024;

/// Reference to a file in the scratch directory, relative to it (no `..`, no absolute).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactRef {
    /// Relative path inside the scratch directory.
    pub rel_path: String,
    /// Size in bytes.
    pub bytes: u64,
    /// BLAKE3 hex digest of the file contents.
    pub digest: String,
}

/// Handshake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// Protocol version.
    pub protocol_version: u32,
    /// Free-form identity ("do-worker 0.1.0 x86_64-pc-windows-msvc").
    pub identity: String,
    /// Process id.
    pub pid: u32,
}

/// Where a decoded frame's samples were written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodedFrame {
    /// Frame index.
    pub index: u32,
    /// Sample buffer.
    pub samples: PixelBufferDesc,
    /// Artifact backing `samples.handle` (the worker fills `rel_path`; the app assigns the handle).
    pub artifact: ArtifactRef,
}

/// Requests from app to worker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// Probe engines and return the capability registry JSON (serialised `CapabilityRegistry`).
    Probe,
    /// Inspect a file (headers, metadata, frames). Cheap; never decodes full samples except for
    /// formats that require it (SVG bounds, PSD composite header).
    Inspect {
        /// Absolute path (already authorised by the app).
        path: String,
    },
    /// Decode one frame to a raw sample buffer in the scratch dir, at source precision.
    Decode {
        /// Path.
        path: String,
        /// Frame/page index.
        frame: u32,
        /// Optional reduced long edge (shrink-on-load allowed; approximate previews only).
        max_edge: Option<u32>,
    },
    /// Validate settings against a source and return the change summary and errors (no work).
    Validate {
        /// Path.
        path: String,
        /// Settings.
        settings: ExportSettings,
    },
    /// Full export pipeline: decode → process → encode → verify, writing the complete artifact
    /// to the scratch dir. The app performs the final atomic move.
    Export {
        /// Path.
        path: String,
        /// Settings.
        settings: ExportSettings,
        /// Masks.
        masks: ProtectionMasks,
        /// Frame selection (None = per `settings.multi_image`).
        frame: Option<u32>,
        /// Reuse an already-encoded artifact if its cache key matches (exact preview reuse).
        reuse_cache_key: Option<String>,
    },
    /// Preview (approximate or exact).
    Preview(PreviewRequest),
    /// Metrics on an existing preview artifact.
    Metrics(MetricsRequest),
    /// Source-referred histograms of the three comparison references for one item.
    ///
    /// Distinct from the display-referred distributions the frontend can compute from a
    /// preview's display buffers: these are the samples **as stored**, at their own
    /// precision and in their own colour space, which is the only form in which a
    /// 16-bit, CMYK, wide-gamut or HDR source can be read honestly.
    Histograms {
        /// Absolute path (already authorised by the app).
        path: String,
        /// The settings whose processing result is being described.
        settings: ExportSettings,
        /// Masks in force, so the processed reference matches what an export would write.
        masks: ProtectionMasks,
        /// Frame/page index (None = frame 0).
        frame: Option<u32>,
        /// Scratch-relative path of a complete encoded artifact — from an *exact* preview
        /// or an export — when one exists. Without it, `decoded_output` is `None` rather
        /// than an estimate.
        encoded_artifact: Option<String>,
    },
    /// Render a thumbnail (long edge px) as sRGB 8-bit RGBA.
    Thumbnail {
        /// Path.
        path: String,
        /// Long edge.
        long_edge: u32,
    },
    /// Cooperative cancellation of an in-flight request.
    Cancel {
        /// Target.
        request_id: u64,
    },
    /// Ask the worker to exit cleanly.
    Shutdown,
}

/// Envelope with a request id for correlation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestFrame {
    /// Unique per app session, monotonically increasing.
    pub request_id: u64,
    /// Request.
    pub request: Request,
}

/// Responses from worker to app.
///
/// `Previewed` makes this enum about 536 bytes, which `clippy::large_enum_variant` flags.
/// The indirection is deliberately **not** taken: exactly one `Response` exists per request,
/// it is deserialised from a JSON frame and moved once into a channel, so the difference is
/// a few hundred bytes per request rather than per pixel — while boxing would add an
/// allocation and a pointer chase to the preview path, which is the one that runs on every
/// slider movement. Sizes here are dominated by `PreviewResult`'s four `PixelBufferDesc`s,
/// which are plain data by design (ADR 0003 §4).
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Response {
    /// Stage/progress update (many per request).
    Progress {
        /// Stage.
        stage: Stage,
        /// Progress.
        progress: Progress,
        /// Message.
        message: Option<String>,
    },
    /// Capability registry JSON.
    Capabilities {
        /// Serialised `CapabilityRegistry`.
        registry_json: String,
    },
    /// Inspection result.
    Inspected(ImageInfo),
    /// Decoded frame.
    Decoded(DecodedFrame),
    /// Validation result.
    Validated {
        /// Summary.
        changes: ChangeSummary,
        /// Blocking errors.
        errors: Vec<DoError>,
        /// Non-blocking warnings.
        warnings: Vec<String>,
    },
    /// Export finished.
    Exported {
        /// Encoded artifact.
        artifact: ArtifactRef,
        /// Cache key.
        cache_key: String,
        /// Verification.
        verification: do_types::job::Verification,
        /// Changes.
        changes: ChangeSummary,
        /// Engines used with versions.
        engines: Vec<(do_types::EngineId, String)>,
        /// Additional artifacts for separate-files export (index, artifact).
        extra: Vec<(u32, ArtifactRef)>,
        /// Metadata dropped/rewritten report.
        metadata_changes: Vec<do_types::metadata::MetadataChange>,
        /// Sidecar JSON artifact if requested.
        sidecar: Option<ArtifactRef>,
    },
    /// Preview finished.
    Previewed {
        /// Result (handles are rel_paths until the app remaps them).
        result: PreviewResult,
        /// Artifacts backing every `PixelBufferDesc.handle` and `encoded_artifact` in `result`.
        artifacts: Vec<(String, ArtifactRef)>,
    },
    /// Metrics finished.
    Measured {
        /// Result.
        result: MetricsResult,
        /// Artifacts backing difference-map handles.
        artifacts: Vec<(String, ArtifactRef)>,
    },
    /// Source-referred histograms.
    Histograms {
        /// Source, processed and (when an encoded artifact existed) decoded-output
        /// distributions.
        set: do_types::metrics::HistogramSet,
    },
    /// Thumbnail.
    Thumbnail {
        /// RGBA8 buffer.
        samples: PixelBufferDesc,
        /// Artifact.
        artifact: ArtifactRef,
    },
    /// Request cancelled.
    Canceled,
    /// Request failed.
    Error(DoError),
    /// Worker acknowledges shutdown.
    Bye,
}

/// Response envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResponseFrame {
    /// Correlates to the request.
    pub request_id: u64,
    /// Monotonic per worker, for ordering checks.
    pub seq: u64,
    /// Response.
    pub response: Response,
}

/// Anything on the wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "snake_case")]
pub enum Frame {
    /// Handshake.
    Hello(Hello),
    /// App → worker.
    Request(RequestFrame),
    /// Worker → app.
    Response(ResponseFrame),
}

/// Write one frame.
pub fn write_frame<W: Write>(w: &mut W, frame: &Frame) -> Result<(), DoError> {
    let json = serde_json::to_vec(frame)
        .map_err(|e| DoError::new(ErrorCode::ProtocolError, e.to_string()))?;
    if json.len() > MAX_FRAME_BYTES as usize {
        return Err(DoError::new(ErrorCode::ProtocolError, "frame too large"));
    }
    w.write_all(&(json.len() as u32).to_le_bytes())?;
    w.write_all(&json)?;
    w.flush()?;
    Ok(())
}

/// Read one frame. Returns `Ok(None)` on clean EOF before a length prefix.
pub fn read_frame<R: Read>(r: &mut R) -> Result<Option<Frame>, DoError> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_le_bytes(len);
    if len > MAX_FRAME_BYTES {
        return Err(DoError::new(
            ErrorCode::ProtocolError,
            format!("frame length {len} exceeds limit"),
        ));
    }
    let mut buf = vec![0u8; len as usize];
    r.read_exact(&mut buf)?;
    let frame = serde_json::from_slice(&buf)
        .map_err(|e| DoError::new(ErrorCode::ProtocolError, e.to_string()))?;
    Ok(Some(frame))
}

/// Validate that an artifact rel_path stays inside the scratch dir.
pub fn validate_rel_path(rel: &str) -> Result<(), DoError> {
    let p = std::path::Path::new(rel);
    if p.is_absolute() || rel.is_empty() {
        return Err(DoError::new(
            ErrorCode::ProtocolError,
            "artifact path must be relative",
        ));
    }
    for c in p.components() {
        match c {
            std::path::Component::Normal(_) => {}
            _ => {
                return Err(DoError::new(
                    ErrorCode::ProtocolError,
                    "artifact path may not contain '..' or roots",
                ))
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_frames() {
        let mut buf = Vec::new();
        let hello = Frame::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            identity: "t".into(),
            pid: 1,
        });
        let req = Frame::Request(RequestFrame {
            request_id: 7,
            request: Request::Probe,
        });
        write_frame(&mut buf, &hello).unwrap();
        write_frame(&mut buf, &req).unwrap();
        let mut cur = std::io::Cursor::new(buf);
        assert_eq!(read_frame(&mut cur).unwrap(), Some(hello));
        assert_eq!(read_frame(&mut cur).unwrap(), Some(req));
        assert_eq!(read_frame(&mut cur).unwrap(), None);
    }

    #[test]
    fn rejects_traversal() {
        assert!(validate_rel_path("../x").is_err());
        assert!(validate_rel_path("/x").is_err());
        #[cfg(windows)]
        assert!(validate_rel_path("C:/x").is_err());
        assert!(validate_rel_path("a/b.bin").is_ok());
    }
}
