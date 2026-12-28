//! Resource-limit enforcement.
//!
//! Every decoder calls [`check_dimensions`] and [`check_samples`] **before** allocating a
//! pixel buffer, using the dimensions the container's *header* declares. A decompression
//! bomb therefore fails at the header, not at the allocation.

use do_types::capability::ResourceLimits;
use do_types::error::{DoError, DoResult, ErrorCode};

fn exceeded(msg: String, suggestion: &str) -> DoError {
    DoError::new(ErrorCode::LimitExceeded, msg).with_suggestion(suggestion)
}

/// Reject header dimensions outside the limit (also catches zero and overflow).
pub fn check_dimensions(width: u64, height: u64, limits: &ResourceLimits) -> DoResult<()> {
    if width == 0 || height == 0 {
        return Err(DoError::new(
            ErrorCode::MalformedInput,
            format!("declared image size {width}x{height} has a zero dimension"),
        ));
    }
    let max = limits.max_dimension as u64;
    if width > max || height > max {
        return Err(exceeded(
            format!("declared image size {width}x{height} exceeds the {max} px per-side limit"),
            "Raise the dimension limit in Settings › Limits if this file is genuinely that large",
        ));
    }
    Ok(())
}

/// Reject a total sample count outside the limit.
///
/// `samples = width × height × channels × frames`, computed in `u128` so a hostile header
/// cannot wrap the product.
pub fn check_samples(
    width: u64,
    height: u64,
    channels: u64,
    frames: u64,
    limits: &ResourceLimits,
) -> DoResult<()> {
    let total = (width as u128)
        .saturating_mul(height as u128)
        .saturating_mul(channels.max(1) as u128)
        .saturating_mul(frames.max(1) as u128);
    if total > limits.max_samples as u128 {
        return Err(exceeded(
            format!(
                "{total} samples ({width}x{height}, {channels} channels, {frames} frame(s)) exceeds the {} sample limit",
                limits.max_samples
            ),
            "Select fewer frames/pages or raise the sample limit in Settings › Limits",
        ));
    }
    Ok(())
}

/// Reject a frame/page count outside the limit.
pub fn check_frames(frames: u64, limits: &ResourceLimits) -> DoResult<()> {
    if frames > limits.max_frames as u64 {
        return Err(exceeded(
            format!(
                "{frames} frames/pages exceeds the {} frame limit",
                limits.max_frames
            ),
            "Select a range of frames, or raise the frame limit in Settings › Limits",
        ));
    }
    Ok(())
}

/// Reject a metadata block larger than the limit.
pub fn check_metadata_bytes(bytes: u64, limits: &ResourceLimits, what: &str) -> DoResult<()> {
    if bytes > limits.max_metadata_bytes {
        return Err(exceeded(
            format!(
                "{what} is {bytes} bytes, above the {} byte metadata limit",
                limits.max_metadata_bytes
            ),
            "Raise the metadata limit in Settings › Limits, or strip metadata on import",
        ));
    }
    Ok(())
}

/// Reject a decompressed stream larger than the limit.
pub fn check_decompressed_bytes(bytes: u64, limits: &ResourceLimits) -> DoResult<()> {
    if bytes > limits.max_decompressed_bytes {
        return Err(exceeded(
            format!(
                "{bytes} decompressed bytes exceeds the {} byte limit",
                limits.max_decompressed_bytes
            ),
            "Raise the decompressed-size limit in Settings › Limits",
        ));
    }
    Ok(())
}

/// Combined pre-allocation check for a still image.
pub fn check_still(
    width: u64,
    height: u64,
    channels: u64,
    bytes_per_sample: u64,
    limits: &ResourceLimits,
) -> DoResult<()> {
    check_dimensions(width, height, limits)?;
    check_samples(width, height, channels, 1, limits)?;
    let bytes = (width as u128)
        .saturating_mul(height as u128)
        .saturating_mul(channels.max(1) as u128)
        .saturating_mul(bytes_per_sample.max(1) as u128);
    check_decompressed_bytes(bytes.min(u64::MAX as u128) as u64, limits)
}

/// Combined pre-allocation check for a sequence.
pub fn check_sequence(
    width: u64,
    height: u64,
    channels: u64,
    bytes_per_sample: u64,
    frames: u64,
    limits: &ResourceLimits,
) -> DoResult<()> {
    check_dimensions(width, height, limits)?;
    check_frames(frames, limits)?;
    check_samples(width, height, channels, frames, limits)?;
    let bytes = (width as u128)
        .saturating_mul(height as u128)
        .saturating_mul(channels.max(1) as u128)
        .saturating_mul(bytes_per_sample.max(1) as u128)
        .saturating_mul(frames.max(1) as u128);
    check_decompressed_bytes(bytes.min(u64::MAX as u128) as u64, limits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_dimension_is_malformed_not_a_limit() {
        let l = ResourceLimits::default();
        assert_eq!(
            check_dimensions(0, 10, &l).unwrap_err().code,
            ErrorCode::MalformedInput
        );
    }

    #[test]
    fn absurd_header_dimensions_exceed_the_limit() {
        let l = ResourceLimits::default();
        assert_eq!(
            check_dimensions(4_000_000_000, 4_000_000_000, &l)
                .unwrap_err()
                .code,
            ErrorCode::LimitExceeded
        );
        assert!(check_dimensions(65_500, 65_500, &l).is_ok());
    }

    #[test]
    fn sample_product_cannot_wrap() {
        let l = ResourceLimits {
            max_samples: 1000,
            ..Default::default()
        };
        // u64::MAX-scale values must saturate, not wrap to a small number.
        assert_eq!(
            check_samples(u64::MAX, u64::MAX, 4, 100, &l)
                .unwrap_err()
                .code,
            ErrorCode::LimitExceeded
        );
        assert!(check_samples(10, 10, 4, 2, &l).is_ok());
        assert_eq!(
            check_samples(10, 10, 4, 3, &l).unwrap_err().code,
            ErrorCode::LimitExceeded
        );
    }

    #[test]
    fn frame_and_metadata_limits() {
        let l = ResourceLimits {
            max_frames: 3,
            max_metadata_bytes: 16,
            ..Default::default()
        };
        assert!(check_frames(3, &l).is_ok());
        assert_eq!(
            check_frames(4, &l).unwrap_err().code,
            ErrorCode::LimitExceeded
        );
        assert!(check_metadata_bytes(16, &l, "EXIF").is_ok());
        let e = check_metadata_bytes(17, &l, "EXIF").unwrap_err();
        assert_eq!(e.code, ErrorCode::LimitExceeded);
        assert!(e.message.contains("EXIF"));
    }

    #[test]
    fn still_and_sequence_helpers_agree_with_the_parts() {
        let l = ResourceLimits::default();
        assert!(check_still(33, 17, 4, 2, &l).is_ok());
        assert!(check_sequence(33, 17, 4, 2, 12, &l).is_ok());
        let tight = ResourceLimits {
            max_decompressed_bytes: 100,
            ..Default::default()
        };
        assert_eq!(
            check_still(33, 17, 4, 2, &tight).unwrap_err().code,
            ErrorCode::LimitExceeded
        );
    }
}
