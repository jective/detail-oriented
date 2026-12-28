//! Analytic sRGB ↔ CIELAB conversions.
//!
//! These exist for two reasons:
//!
//! 1. Pixel read-outs and histograms need a Lab value without building an ICC transform per
//!    pixel.
//! 2. They are an **independent implementation** used to check the LittleCMS transforms in
//!    tests, as the brief requires ("colour transforms checked against trusted reference
//!    results with documented numerical tolerances").
//!
//! Constants: sRGB matrix from IEC 61966-2-1 / BT.709 primaries, D65 white
//! (0.95047, 1.0, 1.08883); Bradford adaptation matrix D65→D50 from the standard
//! published values; D50 white (0.96422, 1.0, 0.82521).
//!
//! ICC's profile connection space is Lab **D50**, so `lab_d50_from_srgb8` is the value an
//! ICC transform to a Lab profile produces. `lab_d65_from_srgb8` is the D65-referenced value
//! usually quoted in textbooks (sRGB red = 53.24, 80.09, 67.20).

/// sRGB → linear (IEC 61966-2-1).
pub fn srgb_to_linear(v: f64) -> f64 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// linear → sRGB (IEC 61966-2-1).
pub fn linear_to_srgb(v: f64) -> f64 {
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

const SRGB_TO_XYZ_D65: [[f64; 3]; 3] = [
    [0.412_456_4, 0.357_576_1, 0.180_437_5],
    [0.212_672_9, 0.715_152_2, 0.072_175_0],
    [0.019_333_9, 0.119_192_0, 0.950_304_1],
];

const BRADFORD_D65_TO_D50: [[f64; 3]; 3] = [
    [1.047_811_2, 0.022_886_6, -0.050_127_0],
    [0.029_542_4, 0.990_484_4, -0.017_049_1],
    [-0.009_234_5, 0.015_043_6, 0.752_131_6],
];

const WHITE_D65: [f64; 3] = [0.950_47, 1.0, 1.088_83];
const WHITE_D50: [f64; 3] = [0.964_22, 1.0, 0.825_21];

fn mul(m: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

fn f_lab(t: f64) -> f64 {
    const DELTA: f64 = 6.0 / 29.0;
    if t > DELTA * DELTA * DELTA {
        t.cbrt()
    } else {
        t / (3.0 * DELTA * DELTA) + 4.0 / 29.0
    }
}

fn f_lab_inv(t: f64) -> f64 {
    const DELTA: f64 = 6.0 / 29.0;
    if t > DELTA {
        t * t * t
    } else {
        3.0 * DELTA * DELTA * (t - 4.0 / 29.0)
    }
}

fn xyz_to_lab(xyz: [f64; 3], white: [f64; 3]) -> [f64; 3] {
    let fx = f_lab(xyz[0] / white[0]);
    let fy = f_lab(xyz[1] / white[1]);
    let fz = f_lab(xyz[2] / white[2]);
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

fn lab_to_xyz(lab: [f64; 3], white: [f64; 3]) -> [f64; 3] {
    let fy = (lab[0] + 16.0) / 116.0;
    let fx = fy + lab[1] / 500.0;
    let fz = fy - lab[2] / 200.0;
    [
        f_lab_inv(fx) * white[0],
        f_lab_inv(fy) * white[1],
        f_lab_inv(fz) * white[2],
    ]
}

fn srgb8_to_xyz_d65(rgb: [u8; 3]) -> [f64; 3] {
    let lin = [
        srgb_to_linear(rgb[0] as f64 / 255.0),
        srgb_to_linear(rgb[1] as f64 / 255.0),
        srgb_to_linear(rgb[2] as f64 / 255.0),
    ];
    mul(&SRGB_TO_XYZ_D65, lin)
}

/// sRGB 8-bit → CIELAB referenced to **D65** (the textbook value).
pub fn lab_d65_from_srgb8(rgb: [u8; 3]) -> [f64; 3] {
    xyz_to_lab(srgb8_to_xyz_d65(rgb), WHITE_D65)
}

/// sRGB 8-bit → CIELAB referenced to **D50** via Bradford adaptation (the ICC PCS value).
pub fn lab_d50_from_srgb8(rgb: [u8; 3]) -> [f64; 3] {
    let xyz50 = mul(&BRADFORD_D65_TO_D50, srgb8_to_xyz_d65(rgb));
    xyz_to_lab(xyz50, WHITE_D50)
}

const XYZ_D65_TO_SRGB: [[f64; 3]; 3] = [
    [3.240_454_2, -1.537_138_5, -0.498_531_4],
    [-0.969_266_0, 1.876_010_8, 0.041_556_0],
    [0.055_643_4, -0.204_025_9, 1.057_225_2],
];

/// CIELAB (D65) → sRGB 8-bit, clipped. Out-of-gamut values clip to the cube face.
pub fn srgb8_from_lab_d65(lab: [f64; 3]) -> [u8; 3] {
    let xyz = lab_to_xyz(lab, WHITE_D65);
    let lin = mul(&XYZ_D65_TO_SRGB, xyz);
    let mut out = [0u8; 3];
    for i in 0..3 {
        let v = linear_to_srgb(lin[i]).clamp(0.0, 1.0);
        out[i] = (v * 255.0).round() as u8;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srgb_red_matches_published_lab_d65() {
        let lab = lab_d65_from_srgb8([255, 0, 0]);
        // Published sRGB red in CIELAB D65: 53.24, 80.09, 67.20.
        assert!((lab[0] - 53.24).abs() < 0.5, "L* = {}", lab[0]);
        assert!((lab[1] - 80.09).abs() < 0.5, "a* = {}", lab[1]);
        assert!((lab[2] - 67.20).abs() < 0.5, "b* = {}", lab[2]);
    }

    #[test]
    fn srgb_primaries_and_neutrals_match_published_lab_d65() {
        // Published CIELAB D65 values for the sRGB primaries and white.
        let cases: [([u8; 3], [f64; 3]); 5] = [
            ([255, 255, 255], [100.0, 0.0, 0.0]),
            ([0, 0, 0], [0.0, 0.0, 0.0]),
            ([0, 255, 0], [87.73, -86.18, 83.18]),
            ([0, 0, 255], [32.30, 79.19, -107.86]),
            ([128, 128, 128], [53.59, 0.0, 0.0]),
        ];
        for (rgb, want) in cases {
            let got = lab_d65_from_srgb8(rgb);
            for i in 0..3 {
                assert!(
                    (got[i] - want[i]).abs() < 0.5,
                    "{rgb:?} component {i}: got {} want {}",
                    got[i],
                    want[i]
                );
            }
        }
    }

    #[test]
    fn lab_round_trip_is_exact_for_in_gamut_colours() {
        for rgb in [
            [255u8, 0, 0],
            [12, 200, 90],
            [128, 128, 128],
            [0, 0, 0],
            [255, 255, 255],
            [3, 7, 250],
        ] {
            let back = srgb8_from_lab_d65(lab_d65_from_srgb8(rgb));
            assert_eq!(back, rgb, "round trip of {rgb:?}");
        }
    }

    #[test]
    fn transfer_function_round_trips() {
        for i in 0..=255u32 {
            let v = i as f64 / 255.0;
            let back = linear_to_srgb(srgb_to_linear(v));
            assert!((back - v).abs() < 1e-9, "{v} -> {back}");
        }
    }

    #[test]
    fn d50_and_d65_lab_differ_as_bradford_predicts() {
        // Both are correct; they are referenced to different illuminants. The D50 value is
        // what an ICC transform into a Lab profile produces.
        let d65 = lab_d65_from_srgb8([255, 0, 0]);
        let d50 = lab_d50_from_srgb8([255, 0, 0]);
        assert!((d50[0] - 54.29).abs() < 0.1, "L*(D50) = {}", d50[0]);
        assert!((d50[1] - 80.84).abs() < 0.2, "a*(D50) = {}", d50[1]);
        assert!((d50[2] - 69.91).abs() < 0.2, "b*(D50) = {}", d50[2]);
        assert!((d65[0] - d50[0]).abs() > 0.5);
        // White is white under both illuminants.
        let w65 = lab_d65_from_srgb8([255, 255, 255]);
        let w50 = lab_d50_from_srgb8([255, 255, 255]);
        for i in 0..3 {
            assert!((w65[i] - w50[i]).abs() < 0.05);
        }
    }
}
