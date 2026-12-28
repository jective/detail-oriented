//! IPTC-IIM (Information Interchange Model) dataset keep/drop.
//!
//! IIM is a flat sequence of records:
//!
//! ```text
//! 0x1C <record:u8> <dataset:u8> <length:u16 big-endian> <data...>
//! ```
//!
//! When the top bit of the length field is set the record uses the *extended* form: the
//! low 15 bits give the number of bytes that hold the real length.
//!
//! In JPEG the datasets live inside an APP13 "Photoshop 3.0" segment as image resource
//! block `0x0404`. [`extract`] unwraps that when present so the rest of the module always
//! works on bare datasets; [`wrap_photoshop`] puts them back.

use crate::groups::{classify_iptc, TagClass};
use do_types::error::{DoError, DoResult, ErrorCode};

/// Photoshop APP13 identifier.
pub const PHOTOSHOP_ID: &[u8] = b"Photoshop 3.0\0";
/// Image resource id that carries IPTC-IIM.
pub const IPTC_RESOURCE_ID: u16 = 0x0404;

/// One IIM dataset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dataset {
    /// Record number (1 = envelope, 2 = application, 7 = pre-object data, 8 = object data).
    pub record: u8,
    /// Dataset number within the record.
    pub dataset: u8,
    /// Payload bytes.
    pub data: Vec<u8>,
    /// Classification.
    pub class: TagClass,
}

impl Dataset {
    /// `record:dataset` label used in reports.
    pub fn label(&self) -> String {
        format!("{}:{}", self.record, self.dataset)
    }
    /// Payload as text if it decodes as UTF-8 (IIM is often Latin-1; lossy either way).
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.data).into_owned()
    }
}

/// Unwrap a Photoshop APP13 blob down to the bare IIM datasets, or return the input if it
/// already is bare IIM. Returns `None` if the blob contains no IPTC resource at all.
pub fn extract(blob: &[u8]) -> Option<Vec<u8>> {
    if blob.first() == Some(&0x1C) {
        return Some(blob.to_vec());
    }
    // Find the Photoshop identifier (JPEG APP13 payload starts with it).
    let start = find(blob, PHOTOSHOP_ID)? + PHOTOSHOP_ID.len();
    let mut i = start;
    while i + 12 <= blob.len() {
        if &blob[i..i + 4] != b"8BIM" {
            // Not at a resource boundary; give up rather than guess.
            return None;
        }
        let id = u16::from_be_bytes([blob[i + 4], blob[i + 5]]);
        i += 6;
        // Pascal string name, padded to an even length.
        let name_len = blob[i] as usize;
        let padded = if (name_len + 1).is_multiple_of(2) {
            name_len + 1
        } else {
            name_len + 2
        };
        i += padded;
        if i + 4 > blob.len() {
            return None;
        }
        let size = u32::from_be_bytes([blob[i], blob[i + 1], blob[i + 2], blob[i + 3]]) as usize;
        i += 4;
        if i + size > blob.len() {
            return None;
        }
        if id == IPTC_RESOURCE_ID {
            return Some(blob[i..i + size].to_vec());
        }
        i += size + (size % 2);
    }
    None
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    (0..=haystack.len() - needle.len()).find(|&i| &haystack[i..i + needle.len()] == needle)
}

/// Wrap bare IIM datasets in a Photoshop 3.0 APP13 payload (as JPEG requires).
pub fn wrap_photoshop(datasets: &[u8]) -> Vec<u8> {
    let mut out = PHOTOSHOP_ID.to_vec();
    out.extend_from_slice(b"8BIM");
    out.extend_from_slice(&IPTC_RESOURCE_ID.to_be_bytes());
    out.push(0); // empty Pascal name
    out.push(0); // pad to even
    out.extend_from_slice(&(datasets.len() as u32).to_be_bytes());
    out.extend_from_slice(datasets);
    if !datasets.len().is_multiple_of(2) {
        out.push(0);
    }
    out
}

/// Parse bare IIM datasets.
pub fn parse(blob: &[u8]) -> DoResult<Vec<Dataset>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < blob.len() {
        if blob[i] != 0x1C {
            // Trailing padding is common; anything else is malformed.
            if blob[i..].iter().all(|&b| b == 0) {
                break;
            }
            return Err(DoError::new(
                ErrorCode::MalformedInput,
                "the IPTC block is not a valid IIM dataset stream",
            )
            .with_detail(format!("unexpected byte 0x{:02X} at offset {i}", blob[i])));
        }
        if i + 5 > blob.len() {
            return Err(DoError::new(
                ErrorCode::MalformedInput,
                "the IPTC block ends inside a dataset header",
            ));
        }
        let record = blob[i + 1];
        let dataset = blob[i + 2];
        let raw_len = u16::from_be_bytes([blob[i + 3], blob[i + 4]]);
        i += 5;
        let len = if raw_len & 0x8000 != 0 {
            let count = (raw_len & 0x7FFF) as usize;
            if count == 0 || count > 8 || i + count > blob.len() {
                return Err(DoError::new(
                    ErrorCode::MalformedInput,
                    "the IPTC block declares an unusable extended length",
                ));
            }
            let mut v: u64 = 0;
            for k in 0..count {
                v = (v << 8) | blob[i + k] as u64;
            }
            i += count;
            v as usize
        } else {
            raw_len as usize
        };
        if i + len > blob.len() {
            return Err(DoError::new(
                ErrorCode::MalformedInput,
                "an IPTC dataset declares more bytes than the block contains",
            )
            .with_detail(format!(
                "record {record}:{dataset} wants {len} bytes, {} remain",
                blob.len() - i
            )));
        }
        out.push(Dataset {
            record,
            dataset,
            data: blob[i..i + len].to_vec(),
            class: classify_iptc(record, dataset),
        });
        i += len;
    }
    Ok(out)
}

/// Re-serialise datasets to bare IIM bytes.
pub fn write(datasets: &[Dataset]) -> Vec<u8> {
    let mut out = Vec::new();
    for d in datasets {
        out.push(0x1C);
        out.push(d.record);
        out.push(d.dataset);
        if d.data.len() < 0x8000 {
            out.extend_from_slice(&(d.data.len() as u16).to_be_bytes());
        } else {
            // Extended form: a 4-byte length.
            out.extend_from_slice(&(0x8004u16).to_be_bytes());
            out.extend_from_slice(&(d.data.len() as u32).to_be_bytes());
        }
        out.extend_from_slice(&d.data);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use do_types::metadata::MetadataGroup;

    fn ds(record: u8, dataset: u8, text: &str) -> Vec<u8> {
        let mut v = vec![0x1C, record, dataset];
        v.extend_from_slice(&(text.len() as u16).to_be_bytes());
        v.extend_from_slice(text.as_bytes());
        v
    }

    fn fixture() -> Vec<u8> {
        let mut v = Vec::new();
        v.extend(ds(2, 80, "A Photographer")); // By-line
        v.extend(ds(2, 116, "(c) 2026")); // Copyright Notice
        v.extend(ds(2, 90, "London")); // City
        v.extend(ds(2, 120, "A caption")); // Caption
        v.extend(ds(2, 55, "20260102")); // Date Created
        v
    }

    #[test]
    fn parses_and_classifies_datasets() {
        let sets = parse(&fixture()).unwrap();
        assert_eq!(sets.len(), 5);
        assert_eq!(sets[0].label(), "2:80");
        assert_eq!(sets[0].text(), "A Photographer");
        assert_eq!(sets[0].class, TagClass::Group(MetadataGroup::Attribution));
        assert_eq!(sets[2].class, TagClass::Group(MetadataGroup::Gps));
        assert_eq!(sets[3].class, TagClass::Group(MetadataGroup::Descriptive));
        assert_eq!(sets[4].class, TagClass::Group(MetadataGroup::Timestamps));
    }

    #[test]
    fn round_trips_byte_for_byte() {
        let blob = fixture();
        let sets = parse(&blob).unwrap();
        assert_eq!(write(&sets), blob);
    }

    #[test]
    fn keeping_a_subset_drops_the_rest() {
        let sets = parse(&fixture()).unwrap();
        let kept: Vec<Dataset> = sets
            .into_iter()
            .filter(|d| d.class == TagClass::Group(MetadataGroup::Attribution))
            .collect();
        let out = write(&kept);
        let back = parse(&out).unwrap();
        assert_eq!(back.len(), 2);
        assert!(back.iter().all(|d| matches!(d.dataset, 80 | 116)));
        assert!(!String::from_utf8_lossy(&out).contains("London"));
    }

    #[test]
    fn photoshop_wrapper_round_trip() {
        let blob = fixture();
        let wrapped = wrap_photoshop(&blob);
        assert!(wrapped.starts_with(PHOTOSHOP_ID));
        assert_eq!(extract(&wrapped).as_deref(), Some(blob.as_slice()));
        // A bare stream is returned unchanged.
        assert_eq!(extract(&blob).as_deref(), Some(blob.as_slice()));
        // Something with no IPTC resource yields None.
        let mut other = PHOTOSHOP_ID.to_vec();
        other.extend_from_slice(b"8BIM");
        other.extend_from_slice(&0x040Fu16.to_be_bytes());
        other.extend_from_slice(&[0, 0]);
        other.extend_from_slice(&4u32.to_be_bytes());
        other.extend_from_slice(&[1, 2, 3, 4]);
        assert_eq!(extract(&other), None);
    }

    #[test]
    fn extended_length_datasets_round_trip() {
        let big = "x".repeat(40_000);
        let mut d = vec![Dataset {
            record: 2,
            dataset: 120,
            data: big.clone().into_bytes(),
            class: classify_iptc(2, 120),
        }];
        d.push(Dataset {
            record: 2,
            dataset: 80,
            data: b"me".to_vec(),
            class: classify_iptc(2, 80),
        });
        let bytes = write(&d);
        let back = parse(&bytes).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].data.len(), 40_000);
        assert_eq!(back[1].text(), "me");
    }

    #[test]
    fn malformed_streams_are_reported_not_guessed() {
        let e = parse(&[0x42, 0x00, 0x01]).unwrap_err();
        assert_eq!(e.code, ErrorCode::MalformedInput);
        // Truncated payload.
        let mut v = vec![0x1C, 2, 80];
        v.extend_from_slice(&100u16.to_be_bytes());
        v.extend_from_slice(b"short");
        let e = parse(&v).unwrap_err();
        assert_eq!(e.code, ErrorCode::MalformedInput);
        // Trailing NUL padding is tolerated.
        let mut ok = fixture();
        ok.extend_from_slice(&[0, 0, 0]);
        assert_eq!(parse(&ok).unwrap().len(), 5);
    }
}
