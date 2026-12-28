//! Reading the EXIF `Orientation` tag (0x0112) out of a TIFF-structured metadata block.
//!
//! # Why this exists here
//!
//! A header-only inspection reports what the *file states*, and the orientation tag is one
//! of the things every viewer acts on: the geometry section and the metadata inspector both
//! need to know which way round the pixels will end up. `decode()` gets the value from
//! libvips (`orientation`), but `inspect()` never opens an image — it walks JPEG markers,
//! or the PNG chunk list — and so used to report `orientation: None` for a file that plainly
//! carries one. That was visible in the running application: `fixtures/generated/orient_6.jpg`
//! showed "an EXIF block of 26 bytes" next to "Orientation — not tagged"
//! (`docs/dev/handoffs.md` § "D2 → backend" 3).
//!
//! `do-metadata` has a full EXIF reader, but `do-codecs` deliberately does not depend on it
//! (the dependency runs the other way round in the pipeline: the codecs hand metadata
//! *blobs* upward). The orientation tag is the one field a decoder must understand to
//! describe its own geometry, and it lives in IFD0 as a single `SHORT` — a self-contained
//! ~60 lines rather than a new crate dependency.
//!
//! # What it will and will not do
//!
//! It reads **IFD0 only**, which is where the specification puts `Orientation`
//! (CIPA DC-008, §4.6.4 Table 4). It never falls back to IFD1 (the thumbnail's own
//! orientation is the thumbnail's), never guesses when the block is truncated or the tag is
//! out of range, and returns `None` for anything it cannot read — which keeps
//! "unknown stays unknown" true.

use do_types::geometry::Orientation;

/// EXIF `Orientation`, IFD0 tag 0x0112.
const TAG_ORIENTATION: u16 = 0x0112;
/// EXIF type 3 = `SHORT` (16-bit unsigned).
const TYPE_SHORT: u16 = 3;

/// The `Orientation` value stored in a TIFF-structured EXIF block, if it states one.
///
/// `block` is the TIFF stream itself — starting at the `II*\0` / `MM\0*` byte-order mark.
/// A JPEG APP1 payload's `Exif\0\0` prefix is tolerated (PNG `eXIf` chunks and
/// `jpeg_header`'s output do not carry it, but some writers do).
pub fn orientation_from_exif(block: &[u8]) -> Option<Orientation> {
    let tiff = block.strip_prefix(b"Exif\0\0").unwrap_or(block);
    if tiff.len() < 8 {
        return None;
    }
    let little = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |at: usize| -> Option<u16> {
        let b: [u8; 2] = tiff.get(at..at + 2)?.try_into().ok()?;
        Some(if little {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    };
    let u32_at = |at: usize| -> Option<u32> {
        let b: [u8; 4] = tiff.get(at..at + 4)?.try_into().ok()?;
        Some(if little {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    };
    // Magic 42 confirms the byte order was read the right way round.
    if u16_at(2)? != 42 {
        return None;
    }
    let ifd0 = u32_at(4)? as usize;
    let count = u16_at(ifd0)? as usize;
    for i in 0..count {
        let entry = ifd0 + 2 + i * 12;
        if u16_at(entry)? != TAG_ORIENTATION {
            continue;
        }
        // A single SHORT fits in the entry's own value field, so no offset is followed.
        // Anything else (a LONG, an array, a writer's mistake) is not the field this
        // reader claims to understand, and reporting nothing is better than a guess.
        if u16_at(entry + 2)? != TYPE_SHORT || u32_at(entry + 4)? != 1 {
            return None;
        }
        let value = u16_at(entry + 8)?;
        let o = Orientation(u8::try_from(value).ok()?);
        return o.is_valid().then_some(o);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal TIFF stream with one IFD0 entry: `Orientation = value`.
    fn exif_with_orientation(value: u16, little: bool) -> Vec<u8> {
        let mut v = Vec::new();
        if little {
            v.extend_from_slice(b"II");
            v.extend_from_slice(&42u16.to_le_bytes());
            v.extend_from_slice(&8u32.to_le_bytes());
            v.extend_from_slice(&1u16.to_le_bytes()); // one entry
            v.extend_from_slice(&TAG_ORIENTATION.to_le_bytes());
            v.extend_from_slice(&TYPE_SHORT.to_le_bytes());
            v.extend_from_slice(&1u32.to_le_bytes());
            v.extend_from_slice(&value.to_le_bytes());
            v.extend_from_slice(&[0, 0]); // padding of the 4-byte value field
            v.extend_from_slice(&0u32.to_le_bytes()); // no IFD1
        } else {
            v.extend_from_slice(b"MM");
            v.extend_from_slice(&42u16.to_be_bytes());
            v.extend_from_slice(&8u32.to_be_bytes());
            v.extend_from_slice(&1u16.to_be_bytes());
            v.extend_from_slice(&TAG_ORIENTATION.to_be_bytes());
            v.extend_from_slice(&TYPE_SHORT.to_be_bytes());
            v.extend_from_slice(&1u32.to_be_bytes());
            v.extend_from_slice(&value.to_be_bytes());
            v.extend_from_slice(&[0, 0]);
            v.extend_from_slice(&0u32.to_be_bytes());
        }
        v
    }

    #[test]
    fn both_byte_orders_are_read() {
        for n in 1..=8u16 {
            for little in [true, false] {
                assert_eq!(
                    orientation_from_exif(&exif_with_orientation(n, little)),
                    Some(Orientation(n as u8)),
                    "orientation {n}, little-endian {little}"
                );
            }
        }
    }

    #[test]
    fn an_apr1_exif_prefix_is_tolerated() {
        let mut v = b"Exif\0\0".to_vec();
        v.extend_from_slice(&exif_with_orientation(6, true));
        assert_eq!(orientation_from_exif(&v), Some(Orientation(6)));
    }

    #[test]
    fn nothing_readable_stays_unknown() {
        // No block, no byte-order mark, wrong magic, truncated, and an out-of-range value
        // all report nothing rather than a fabricated 1.
        assert_eq!(orientation_from_exif(&[]), None);
        assert_eq!(orientation_from_exif(b"not exif at all"), None);
        assert_eq!(orientation_from_exif(b"II\x2b\0\x08\0\0\0"), None);
        let full = exif_with_orientation(6, true);
        for cut in 0..full.len() {
            let _ = orientation_from_exif(&full[..cut]);
        }
        assert_eq!(orientation_from_exif(&full[..12]), None);
        assert_eq!(orientation_from_exif(&exif_with_orientation(0, true)), None);
        assert_eq!(orientation_from_exif(&exif_with_orientation(9, true)), None);
        assert_eq!(
            orientation_from_exif(&exif_with_orientation(300, true)),
            None
        );
    }

    #[test]
    fn a_block_with_other_tags_but_no_orientation_reports_nothing() {
        // Two entries, neither of them 0x0112 (ImageWidth 0x0100 and ImageLength 0x0101).
        let mut v = b"II".to_vec();
        v.extend_from_slice(&42u16.to_le_bytes());
        v.extend_from_slice(&8u32.to_le_bytes());
        v.extend_from_slice(&2u16.to_le_bytes());
        for tag in [0x0100u16, 0x0101] {
            v.extend_from_slice(&tag.to_le_bytes());
            v.extend_from_slice(&TYPE_SHORT.to_le_bytes());
            v.extend_from_slice(&1u32.to_le_bytes());
            v.extend_from_slice(&16u16.to_le_bytes());
            v.extend_from_slice(&[0, 0]);
        }
        v.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(orientation_from_exif(&v), None);
    }
}
