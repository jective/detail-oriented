//! Standard base64 (RFC 4648 §4, with padding).
//!
//! Implemented here rather than added as a dependency: the pinned dependency set
//! (ADR 0002 / `[workspace.dependencies]`) has no base64 crate, and the sidecar needs
//! exactly this one, well-tested encoding for binary blocks.

use do_types::error::{DoError, DoResult, ErrorCode};

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encode bytes as standard base64 with `=` padding.
pub fn encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(n >> 6) as usize & 63] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[n as usize & 63] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn value_of(c: u8) -> Option<u32> {
    Some(match c {
        b'A'..=b'Z' => (c - b'A') as u32,
        b'a'..=b'z' => (c - b'a') as u32 + 26,
        b'0'..=b'9' => (c - b'0') as u32 + 52,
        b'+' => 62,
        b'/' => 63,
        _ => return None,
    })
}

/// Decode standard base64. Whitespace is ignored; anything else is an error.
pub fn decode(text: &str) -> DoResult<Vec<u8>> {
    let cleaned: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !cleaned.len().is_multiple_of(4) {
        return Err(DoError::new(
            ErrorCode::InvalidPersistedData,
            "base64 data has a length that is not a multiple of 4",
        ));
    }
    let mut out = Vec::with_capacity(cleaned.len() / 4 * 3);
    for group in cleaned.chunks(4) {
        let mut n = 0u32;
        let mut pad = 0;
        for (i, &c) in group.iter().enumerate() {
            if c == b'=' {
                if i < 2 {
                    return Err(DoError::new(
                        ErrorCode::InvalidPersistedData,
                        "base64 padding appears too early in a group",
                    ));
                }
                pad += 1;
                n <<= 6;
                continue;
            }
            if pad > 0 {
                return Err(DoError::new(
                    ErrorCode::InvalidPersistedData,
                    "base64 data continues after padding",
                ));
            }
            let v = value_of(c).ok_or_else(|| {
                DoError::new(
                    ErrorCode::InvalidPersistedData,
                    format!("base64 data contains an invalid character 0x{c:02X}"),
                )
            })?;
            n = (n << 6) | v;
        }
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc4648_test_vectors() {
        for (input, expected) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(encode(input.as_bytes()), expected, "encode {input:?}");
            assert_eq!(
                decode(expected).unwrap(),
                input.as_bytes(),
                "decode {expected:?}"
            );
        }
    }

    #[test]
    fn round_trips_every_byte_length_up_to_300() {
        for n in 0..300usize {
            let data: Vec<u8> = (0..n).map(|i| (i * 7 % 256) as u8).collect();
            let text = encode(&data);
            assert_eq!(decode(&text).unwrap(), data, "length {n}");
        }
    }

    #[test]
    fn round_trips_all_byte_values() {
        let data: Vec<u8> = (0..=255u8).collect();
        assert_eq!(decode(&encode(&data)).unwrap(), data);
    }

    #[test]
    fn rejects_malformed_input() {
        assert!(decode("Zg=").is_err(), "bad length");
        assert!(decode("Z!==").is_err(), "invalid character");
        assert!(decode("=Zm8").is_err(), "early padding");
        assert!(decode("Zg==Zg==").is_ok(), "two padded groups are legal");
        assert!(decode("Z=g=").is_err(), "data after padding");
    }

    #[test]
    fn whitespace_is_ignored() {
        assert_eq!(decode("Zm9v\n YmFy").unwrap(), b"foobar");
    }
}
