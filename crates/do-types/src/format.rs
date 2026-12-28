//! Container / codec format identifiers and engine identifiers.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Every file type the application knows about. Whether a format can actually be
/// decoded or encoded in *this* build is answered by the capability registry, not
/// by this enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "format.ts")]
pub enum Format {
    /// JPEG / JFIF / EXIF (ISO/IEC 10918).
    Jpeg,
    /// Portable Network Graphics, still image.
    Png,
    /// Animated PNG (PNG with acTL/fcTL/fdAT chunks). Treated as a distinct destination.
    Apng,
    /// WebP (VP8 / VP8L / animated).
    Webp,
    /// AVIF (AV1 in HEIF container).
    Avif,
    /// JPEG XL.
    Jxl,
    /// Tagged Image File Format.
    Tiff,
    /// HEIF container with HEVC (`heic`) or other codecs.
    Heif,
    /// Graphics Interchange Format.
    Gif,
    /// Windows bitmap.
    Bmp,
    /// Windows icon container.
    Ico,
    /// Quite OK Image.
    Qoi,
    /// Scalable Vector Graphics (rasterized on import; never an export destination).
    Svg,
    /// Adobe Photoshop document (composite import only).
    Psd,
    /// OpenEXR (optional coverage).
    Exr,
    /// JPEG 2000 (optional coverage).
    Jp2,
    /// PNM family: PBM/PGM/PPM/PFM/PAM (optional coverage).
    Pnm,
    /// Truevision TGA (optional coverage).
    Tga,
    /// Camera RAW. Recorded as excluded unless a tested development adapter exists.
    CameraRaw,
}

impl Format {
    /// Canonical lower-case file extension used when writing.
    pub fn default_extension(self) -> &'static str {
        match self {
            Format::Jpeg => "jpg",
            Format::Png => "png",
            Format::Apng => "png",
            Format::Webp => "webp",
            Format::Avif => "avif",
            Format::Jxl => "jxl",
            Format::Tiff => "tif",
            Format::Heif => "heic",
            Format::Gif => "gif",
            Format::Bmp => "bmp",
            Format::Ico => "ico",
            Format::Qoi => "qoi",
            Format::Svg => "svg",
            Format::Psd => "psd",
            Format::Exr => "exr",
            Format::Jp2 => "jp2",
            Format::Pnm => "pnm",
            Format::Tga => "tga",
            Format::CameraRaw => "dng",
        }
    }

    /// All extensions (lower-case, no dot) that may indicate this format. Sniffing
    /// magic bytes is authoritative; extensions only pre-filter directory scans.
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Format::Jpeg => &["jpg", "jpeg", "jpe", "jfif"],
            Format::Png => &["png"],
            Format::Apng => &["apng", "png"],
            Format::Webp => &["webp"],
            Format::Avif => &["avif", "avifs"],
            Format::Jxl => &["jxl"],
            Format::Tiff => &["tif", "tiff"],
            Format::Heif => &["heic", "heif", "hif"],
            Format::Gif => &["gif"],
            Format::Bmp => &["bmp", "dib"],
            Format::Ico => &["ico", "cur"],
            Format::Qoi => &["qoi"],
            Format::Svg => &["svg", "svgz"],
            Format::Psd => &["psd", "psb"],
            Format::Exr => &["exr"],
            Format::Jp2 => &["jp2", "j2k", "jpc", "j2c", "jpx"],
            Format::Pnm => &["pnm", "ppm", "pgm", "pbm", "pfm", "pam"],
            Format::Tga => &["tga", "tpic"],
            Format::CameraRaw => &[
                "dng", "cr2", "cr3", "nef", "arw", "orf", "rw2", "raf", "pef", "srw", "3fr", "iiq",
                "erf",
            ],
        }
    }

    /// Human-readable display name.
    pub fn display_name(self) -> &'static str {
        match self {
            Format::Jpeg => "JPEG",
            Format::Png => "PNG",
            Format::Apng => "APNG",
            Format::Webp => "WebP",
            Format::Avif => "AVIF",
            Format::Jxl => "JPEG XL",
            Format::Tiff => "TIFF",
            Format::Heif => "HEIF/HEIC",
            Format::Gif => "GIF",
            Format::Bmp => "BMP",
            Format::Ico => "ICO",
            Format::Qoi => "QOI",
            Format::Svg => "SVG",
            Format::Psd => "PSD",
            Format::Exr => "OpenEXR",
            Format::Jp2 => "JPEG 2000",
            Format::Pnm => "PNM",
            Format::Tga => "TGA",
            Format::CameraRaw => "Camera RAW",
        }
    }

    /// Every variant, in registry order.
    pub const ALL: [Format; 19] = [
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
        Format::Svg,
        Format::Psd,
        Format::Exr,
        Format::Jp2,
        Format::Pnm,
        Format::Tga,
        Format::CameraRaw,
    ];
}

/// Identifies which concrete engine (library or managed helper executable) performs work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "format.ts")]
pub enum EngineId {
    /// libvips (dynamically linked bundle): broad decoding, geometry, TIFF/GIF/WebP-anim save paths.
    Libvips,
    /// MozJPEG via `mozjpeg-sys` (statically linked).
    Mozjpeg,
    /// Jpegli via managed `cjpegli`/`djpegli` helper processes (built from google/jpegli).
    Jpegli,
    /// OxiPNG (pure Rust) with optional Zopfli deflate.
    Oxipng,
    /// libimagequant via the `imagequant` crate (GPL-3.0-or-later option).
    Imagequant,
    /// libwebp via `libwebp-sys` (statically linked).
    Libwebp,
    /// libavif tools (`avifenc`/`avifdec`; aom encoder, dav1d decoder) as managed helpers.
    LibavifTools,
    /// libjxl via `jpegxl-rs`, linked to the bundled libjxl shared library.
    Libjxl,
    /// jxl-oxide pure-Rust JPEG XL decoder (independent verification decoder).
    JxlOxide,
    /// libheif with HEVC codecs as a managed helper (built from source; see gating notes).
    LibheifHelper,
    /// `image` crate codecs (BMP, ICO, QOI, GIF decode, TGA, PNM…).
    ImageCrate,
    /// `png` crate (APNG read/write, PNG 16-bit paths).
    PngCrate,
    /// `gif` crate.
    GifCrate,
    /// resvg (SVG rasterization).
    Resvg,
    /// `psd` crate composite reader.
    PsdCrate,
    /// LittleCMS 2 via `lcms2` (statically linked).
    Lcms2,
    /// libjxl reference `ssimulacra2` tool (managed helper).
    Ssimulacra2Tool,
    /// libjxl reference `butteraugli_main` tool (managed helper).
    ButteraugliTool,
    /// Built-in Rust implementation (hashing, difference maps, histograms, naming…).
    Builtin,
}
