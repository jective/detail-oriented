//! The stable adapter API. Workstream B builds on these traits; they are additive-only.
//!
//! Shape of the contract:
//!
//! * [`Decoder`] answers three questions — *what engine am I* ([`Decoder::probe`]),
//!   *what is in this file* ([`Decoder::inspect`]), and *give me the samples*
//!   ([`Decoder::decode`]). `inspect` never allocates pixel buffers.
//! * [`Encoder`] takes an [`EncodeInput`] (samples + the metadata blobs the caller wants
//!   embedded + the original JPEG bytes when a reconstruction path is possible) and returns
//!   [`Encoded`], which records **which** engines ran, which metadata kinds were actually
//!   written, and which were refused by the container.
//! * Every decoder enforces [`ResourceLimits`] *before* allocating.
//! * Cancellation is a `&dyn Fn() -> bool` polled at frame boundaries and around helper
//!   process waits; adapters return [`ErrorCode::Canceled`].

use do_raster::{Raster, RasterSequence};
use do_types::capability::{EngineInfo, MetadataKind, ResourceLimits};
use do_types::error::{DoError, DoResult, ErrorCode};
use do_types::format::{EngineId, Format};
use do_types::geometry::{Density, Orientation};
use do_types::inspect::ImageInfo;
use do_types::params::EncodeParams;
use std::path::Path;

/// Which frames/pages a caller wants out of a container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FrameSelection {
    /// Every frame/page (never silently truncated; a limit breach is an error).
    #[default]
    All,
    /// One specific zero-based index (explicit user choice).
    Index(u32),
    /// A half-open range `[start, end)` of indices.
    Range {
        /// First index, inclusive.
        start: u32,
        /// End index, exclusive.
        end: u32,
    },
}

impl FrameSelection {
    /// True if index `i` is wanted.
    pub fn wants(self, i: u32) -> bool {
        match self {
            FrameSelection::All => true,
            FrameSelection::Index(n) => i == n,
            FrameSelection::Range { start, end } => i >= start && i < end,
        }
    }

    /// Resolve to a concrete inclusive-exclusive range against a known frame count.
    pub fn resolve(self, count: u32) -> DoResult<(u32, u32)> {
        let (a, b) = match self {
            FrameSelection::All => (0, count),
            FrameSelection::Index(n) => (n, n.saturating_add(1)),
            FrameSelection::Range { start, end } => (start, end),
        };
        if a >= count || b > count || a >= b {
            return Err(DoError::new(
                ErrorCode::ParameterOutOfRange,
                format!("frame selection {a}..{b} is outside 0..{count}"),
            ));
        }
        Ok((a, b))
    }
}

/// Metadata blobs travelling verbatim between decoders, the pipeline and encoders.
///
/// Adapters never parse these; they only move the bytes. Workstream B's metadata layer
/// rewrites the contents (stale dimensions, orientation, policy filtering) before handing
/// them back for embedding.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetadataBlobs {
    /// ICC profile bytes, verbatim.
    pub icc: Option<Vec<u8>>,
    /// EXIF block. **TIFF-structured, without the JPEG `Exif\0\0` prefix.**
    pub exif: Option<Vec<u8>>,
    /// XMP packet (UTF-8 XML), without a trailing NUL.
    pub xmp: Option<Vec<u8>>,
    /// IPTC-IIM block.
    pub iptc: Option<Vec<u8>>,
    /// Format-native text records (PNG tEXt / TIFF ImageDescription / …).
    pub native_text: Vec<(String, String)>,
}

impl MetadataBlobs {
    /// Kinds present in this bundle.
    pub fn kinds(&self) -> Vec<MetadataKind> {
        let mut v = Vec::new();
        if self.icc.is_some() {
            v.push(MetadataKind::Icc);
        }
        if self.exif.is_some() {
            v.push(MetadataKind::Exif);
        }
        if self.xmp.is_some() {
            v.push(MetadataKind::Xmp);
        }
        if self.iptc.is_some() {
            v.push(MetadataKind::Iptc);
        }
        if !self.native_text.is_empty() {
            v.push(MetadataKind::NativeText);
        }
        v
    }

    /// Total bytes of all blobs (checked against `max_metadata_bytes`).
    pub fn total_bytes(&self) -> u64 {
        let f = |o: &Option<Vec<u8>>| o.as_ref().map(|v| v.len() as u64).unwrap_or(0);
        f(&self.icc)
            + f(&self.exif)
            + f(&self.xmp)
            + f(&self.iptc)
            + self
                .native_text
                .iter()
                .map(|(k, v)| (k.len() + v.len()) as u64)
                .sum::<u64>()
    }

    /// True if nothing is carried.
    pub fn is_empty(&self) -> bool {
        self.icc.is_none()
            && self.exif.is_none()
            && self.xmp.is_none()
            && self.iptc.is_none()
            && self.native_text.is_empty()
    }
}

/// Result of a decode: samples at source precision plus everything needed to describe them.
#[derive(Debug, Clone)]
pub struct Decoded {
    /// Frames/pages actually decoded, at source precision.
    pub sequence: RasterSequence,
    /// The same description `inspect` would return for this file.
    pub info: ImageInfo,
    /// Metadata blobs found in the container, verbatim.
    pub metadata: MetadataBlobs,
    /// Engine that produced the samples.
    pub decoded_by: EngineId,
    /// Original JPEG bytes when the source is a JPEG (or a JXL carrying reconstruction
    /// data), so a JXL reconstruction encode can be attempted without re-reading the file.
    pub source_jpeg: Option<Vec<u8>>,
    /// Honest notes ("EXIF orientation 6 reported, not applied", "page 3 of 5 selected").
    pub notes: Vec<String>,
}

impl Decoded {
    /// First frame.
    pub fn first(&self) -> DoResult<&Raster> {
        self.sequence
            .frames
            .first()
            .ok_or_else(|| DoError::new(ErrorCode::MalformedInput, "decoder produced no frames"))
    }

    /// Consume into a single raster; errors if the source has more than one frame, so no
    /// caller can silently use the first frame of an animation.
    pub fn into_single(mut self) -> DoResult<Raster> {
        if self.sequence.frames.len() != 1 {
            return Err(DoError::new(
                ErrorCode::IncompatibleParameters,
                format!(
                    "source has {} frames/pages; select one explicitly",
                    self.sequence.frames.len()
                ),
            )
            .with_suggestion("Choose a frame index or a destination that preserves all frames"));
        }
        Ok(self.sequence.frames.remove(0))
    }
}

/// Everything an encoder needs.
#[derive(Debug, Clone)]
pub struct EncodeInput<'a> {
    /// Samples to encode. One frame for stills; encoders that cannot represent multiple
    /// frames reject a longer sequence with `IncompatibleParameters` rather than flattening.
    pub sequence: &'a RasterSequence,
    /// Metadata the caller wants embedded. The encoder embeds what the container supports
    /// and reports the rest in [`Encoded::not_embedded`].
    pub metadata: &'a MetadataBlobs,
    /// Physical density to write into the container, if the caller wants one.
    pub density: Option<Density>,
    /// Orientation tag to write (only where the destination can carry it).
    pub orientation: Option<Orientation>,
    /// Original JPEG byte stream — required by JXL `JpegReconstruction` mode and by the
    /// MozJPEG lossless coefficient transform path.
    pub source_jpeg: Option<&'a [u8]>,
    /// Source container format, for adapters that can reuse source structures
    /// (GIF palette reuse, JPEG transforms).
    pub source_format: Option<Format>,
}

impl<'a> EncodeInput<'a> {
    /// Minimal input carrying only samples.
    pub fn new(sequence: &'a RasterSequence, metadata: &'a MetadataBlobs) -> Self {
        Self {
            sequence,
            metadata,
            density: None,
            orientation: None,
            source_jpeg: None,
            source_format: None,
        }
    }

    /// The single frame, or an error naming the real frame count.
    pub fn single(&self) -> DoResult<&'a Raster> {
        match self.sequence.frames.len() {
            1 => Ok(&self.sequence.frames[0]),
            n => Err(DoError::new(
                ErrorCode::IncompatibleParameters,
                format!("destination stores one image but {n} frames/pages were supplied"),
            )
            .with_suggestion(
                "Choose an animated/multi-page destination, export separate files, or select one index",
            )),
        }
    }
}

/// A finished encode.
#[derive(Debug, Clone, Default)]
pub struct Encoded {
    /// Encoded container bytes.
    pub bytes: Vec<u8>,
    /// Engines that ran, with the version each reported, in execution order.
    pub engines: Vec<(EngineId, String)>,
    /// Honest notes about what happened ("alpha premultiplied by the encoder", "1 of 3
    /// requested tiles ignored: autotiling on").
    pub notes: Vec<String>,
    /// Metadata kinds actually written into the container.
    pub embedded: Vec<MetadataKind>,
    /// Metadata kinds the caller supplied that this container/engine cannot carry, with
    /// the reason.
    pub not_embedded: Vec<(MetadataKind, String)>,
}

impl Encoded {
    /// Construct with bytes and one engine.
    pub fn new(bytes: Vec<u8>, engine: EngineId, version: impl Into<String>) -> Self {
        Self {
            bytes,
            engines: vec![(engine, version.into())],
            notes: Vec::new(),
            embedded: Vec::new(),
            not_embedded: Vec::new(),
        }
    }
    /// Record a note.
    pub fn note(&mut self, n: impl Into<String>) {
        self.notes.push(n.into());
    }
    /// Record that a metadata kind was written.
    pub fn wrote(&mut self, k: MetadataKind) {
        if !self.embedded.contains(&k) {
            self.embedded.push(k);
        }
    }
    /// Record that a metadata kind could not be written.
    pub fn refused(&mut self, k: MetadataKind, why: impl Into<String>) {
        self.not_embedded.push((k, why.into()));
    }
    /// Record every kind present in `blobs` as refused, with one shared reason.
    pub fn refuse_all(&mut self, blobs: &MetadataBlobs, why: &str) {
        for k in blobs.kinds() {
            self.refused(k, why);
        }
    }
}

/// A decoding adapter for one format.
pub trait Decoder: Send + Sync {
    /// Which engine this adapter uses and whether it is available in this installation.
    fn probe(&self) -> EngineInfo;

    /// Describe the file without decoding pixels. Enforces the metadata/frame limits.
    fn inspect(&self, path: &Path, limits: &ResourceLimits) -> DoResult<ImageInfo>;

    /// Decode the selected frames at source precision. `cancel` is polled at least once
    /// per frame and around any helper process wait.
    fn decode(
        &self,
        path: &Path,
        frame: FrameSelection,
        limits: &ResourceLimits,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Decoded>;
}

/// An encoding adapter for one destination format.
pub trait Encoder: Send + Sync {
    /// Which engine this adapter uses and whether it is available in this installation.
    fn probe(&self) -> EngineInfo;

    /// Encode. Every field of the matching `params` variant is either used or explicitly
    /// rejected with [`ErrorCode::IncompatibleParameters`] / [`ErrorCode::ParameterOutOfRange`].
    fn encode(
        &self,
        input: &EncodeInput,
        params: &EncodeParams,
        cancel: &dyn Fn() -> bool,
    ) -> DoResult<Encoded>;
}

/// Helper: bail out with `Canceled` if the callback says so.
pub fn check_cancel(cancel: &dyn Fn() -> bool) -> DoResult<()> {
    if cancel() {
        Err(DoError::canceled())
    } else {
        Ok(())
    }
}

/// Helper: a `cancel` callback that never cancels (tests, synchronous callers).
pub fn never_cancel() -> impl Fn() -> bool {
    || false
}

/// Shorthand for the "these parameters cannot be honoured together" error.
pub fn incompatible(msg: impl Into<String>) -> DoError {
    DoError::new(ErrorCode::IncompatibleParameters, msg)
}

/// Shorthand for the "this parameter is outside the engine's range" error.
pub fn out_of_range(param: &str, value: impl std::fmt::Display, range: &str) -> DoError {
    DoError::new(
        ErrorCode::ParameterOutOfRange,
        format!("{param} = {value} is outside the valid range {range}"),
    )
}

/// Shorthand for "the wrong params variant reached this encoder" (a programming error).
pub fn wrong_params(expected: Format) -> DoError {
    DoError::internal(format!(
        "encoder for {} received parameters for another format",
        expected.display_name()
    ))
}
