//! Metadata read/write policies (EXIF/XMP/IPTC/ICC) with dropped-field reporting.
//!
//! # Layout
//!
//! * [`container`] — read the metadata blocks out of a JPEG/PNG/WebP byte stream and
//!   state what each destination container can carry ([`container::destination_supports`]).
//! * [`exif`] — parse a TIFF-structured EXIF block into typed fields and **write a new
//!   one** (a read-only parser is not sufficient for metadata writing).
//! * [`xmp`] — a namespace-aware XMP packet editor: drop properties, restamp structural
//!   ones, keep everything else byte-for-byte.
//! * [`iptc`] — IPTC-IIM dataset extraction from a Photoshop IRB, parsing and writing.
//! * [`groups`] — the single classification table: EXIF tag / XMP property / IPTC
//!   dataset → [`do_types::metadata::MetadataGroup`] or "structural".
//! * [`policy`] — apply a [`do_types::metadata::MetadataPolicy`] and produce the
//!   field-level report.
//! * [`sidecar`] — the optional JSON sidecar of the *source* metadata.
//! * [`base64`] — dependency-free base64 for opaque blocks in the sidecar.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod base64;
pub mod container;
pub mod exif;
pub mod groups;
pub mod iptc;
pub mod policy;
pub mod sidecar;
pub mod xmp;

pub use container::{destination_supports, kind_name, read_container, MetadataBundle, NativeText};
pub use policy::{apply, keep_groups, KeepSet, PolicyOutcome, RewriteContext};
