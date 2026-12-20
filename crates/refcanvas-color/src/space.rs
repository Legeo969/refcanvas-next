//! 色彩空间与传递函数：sRGB / 线性 RGB / CIE XYZ / CIELAB / OKLab。
//!
//! 全部为纯数学函数（无 IO、无 GPU），矩阵系数取自 IEC 61966-2-1（sRGB, D65）
//! 与 Björn Ottosson 的 OKLab 定义。

/// sRGB 编码值（0..1，gamma 空间）-> 线性光（0..1）。
pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// 线性光（0..1）-> sRGB 编码值（0..1，gamma 空间）。
pub fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// 8-bit sRGB 通道 -> 线性光。
pub fn srgb8_to_linear(value: u8) -> f32 {
    srgb_to_linear(f32::from(value) / 255.0)
}

/// 线性光 -> 8-bit sRGB 通道（夹紧到 `[0, 255]`）。
pub fn linear_to_srgb8(c: f32) -> u8 {
    let encoded = linear_to_srgb(c.clamp(0.0, 1.0));
    (encoded * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

/// 线性 sRGB 三通道 -> CIE XYZ（D65）。
pub fn linear_rgb_to_xyz(rgb: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = rgb;
    [
        0.412_456_4 * r + 0.357_576_1 * g + 0.180_437_5 * b,
        0.212_672_9 * r + 0.715_152_2 * g + 0.072_175_0 * b,
        0.019_333_9 * r + 0.119_192 * g + 0.950_304_1 * b,
    ]
}

/// CIE XYZ（D65）-> 线性 sRGB 三通道。
pub fn xyz_to_linear_rgb(xyz: [f32; 3]) -> [f32; 3] {
    let [x, y, z] = xyz;
    [
        3.240_454_2 * x - 1.537_138_5 * y - 0.498_531_4 * z,
        -0.969_266 * x + 1.876_010_8 * y + 0.041_556_0 * z,
        0.055_643_4 * x - 0.204_025_9 * y + 1.057_225_2 * z,
    ]
}

/// D65 参考白（XYZ）。
pub const D65_WHITE: [f32; 3] = [0.950_47, 1.0, 1.088_83];

fn lab_f(t: f32) -> f32 {
    const DELTA: f32 = 6.0 / 29.0;
    if t > DELTA * DELTA * DELTA {
        t.cbrt()
    } else {
        t / (3.0 * DELTA * DELTA) + 4.0 / 29.0
    }
}

fn lab_f_inv(t: f32) -> f32 {
    const DELTA: f32 = 6.0 / 29.0;
    if t > DELTA {
        t * t * t
    } else {
        3.0 * DELTA * DELTA * (t - 4.0 / 29.0)
    }
}

/// CIE XYZ（D65）-> CIELAB（`L*` 0..100，`a*`/`b*` 约 -128..127）。
pub fn xyz_to_lab(xyz: [f32; 3]) -> [f32; 3] {
    let fx = lab_f(xyz[0] / D65_WHITE[0]);
    let fy = lab_f(xyz[1] / D65_WHITE[1]);
    let fz = lab_f(xyz[2] / D65_WHITE[2]);
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

/// CIELAB -> CIE XYZ（D65）。
pub fn lab_to_xyz(lab: [f32; 3]) -> [f32; 3] {
    let fy = (lab[0] + 16.0) / 116.0;
    let fx = fy + lab[1] / 500.0;
    let fz = fy - lab[2] / 200.0;
    [
        D65_WHITE[0] * lab_f_inv(fx),
        D65_WHITE[1] * lab_f_inv(fy),
        D65_WHITE[2] * lab_f_inv(fz),
    ]
}

/// 线性 sRGB -> CIELAB。
pub fn linear_to_lab(rgb: [f32; 3]) -> [f32; 3] {
    xyz_to_lab(linear_rgb_to_xyz(rgb))
}

/// CIELAB -> 线性 sRGB。
pub fn lab_to_linear(lab: [f32; 3]) -> [f32; 3] {
    xyz_to_linear_rgb(lab_to_xyz(lab))
}

/// 线性 sRGB -> OKLab（`L` 0..1，`a`/`b` 约 -0.4..0.4）。
pub fn linear_to_oklab(rgb: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = rgb;
    let l = 0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b;
    let m = 0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b;
    let s = 0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b;
    let l_ = l.cbrt();
    let m_ = m.cbrt();
    let s_ = s.cbrt();
    [
        0.210_454_26 * l_ + 0.793_617_8 * m_ - 0.004_072_047 * s_,
        1.977_998_5 * l_ - 2.428_592_2 * m_ + 0.450_593_7 * s_,
        0.025_904_037 * l_ + 0.782_771_77 * m_ - 0.808_675_77 * s_,
    ]
}

/// OKLab -> 线性 sRGB。
pub fn oklab_to_linear(lab: [f32; 3]) -> [f32; 3] {
    let [l, a, b] = lab;
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
    let l3 = l_ * l_ * l_;
    let m3 = m_ * m_ * m_;
    let s3 = s_ * s_ * s_;
    [
        4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3,
        -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_38 * s3,
        -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3,
    ]
}

/// sRGB 编码值（0..1）-> OKLab。
pub fn srgb_to_oklab(rgb: [f32; 3]) -> [f32; 3] {
    linear_to_oklab([
        srgb_to_linear(rgb[0]),
        srgb_to_linear(rgb[1]),
        srgb_to_linear(rgb[2]),
    ])
}

/// OKLab -> sRGB 编码值（0..1，未夹紧）。
pub fn oklab_to_srgb(lab: [f32; 3]) -> [f32; 3] {
    let linear = oklab_to_linear(lab);
    [
        linear_to_srgb(linear[0]),
        linear_to_srgb(linear[1]),
        linear_to_srgb(linear[2]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32, tol: f32) -> bool {
        (a - b).abs() <= tol
    }

    #[test]
    fn srgb_transfer_roundtrips() {
        for step in 0..=32 {
            let encoded = step as f32 / 32.0;
            let linear = srgb_to_linear(encoded);
            let back = linear_to_srgb(linear);
            assert!(
                close(back, encoded, 1.0e-5),
                "roundtrip failed for {encoded}: {back}"
            );
        }
        assert!(close(srgb_to_linear(0.0), 0.0, 1.0e-9));
        assert!(close(srgb_to_linear(1.0), 1.0, 1.0e-6));
        assert_eq!(linear_to_srgb8(srgb8_to_linear(200)), 200);
    }

    #[test]
    fn linear_rgb_xyz_roundtrips() {
        let samples = [
            [0.0, 0.0, 0.0],
            [1.0, 1.0, 1.0],
            [0.25, 0.5, 0.75],
            [0.9, 0.1, 0.3],
        ];
        for rgb in samples {
            let back = xyz_to_linear_rgb(linear_rgb_to_xyz(rgb));
            for i in 0..3 {
                assert!(
                    close(back[i], rgb[i], 1.0e-4),
                    "xyz roundtrip {rgb:?} -> {back:?}"
                );
            }
        }
    }

    #[test]
    fn white_maps_to_lab_reference_white() {
        let lab = linear_to_lab([1.0, 1.0, 1.0]);
        assert!(close(lab[0], 100.0, 1.0e-2), "L* = {}", lab[0]);
        assert!(close(lab[1], 0.0, 1.0e-2), "a* = {}", lab[1]);
        assert!(close(lab[2], 0.0, 1.0e-2), "b* = {}", lab[2]);
    }

    #[test]
    fn lab_roundtrips_through_linear_rgb() {
        let samples = [[0.2, 0.4, 0.6], [0.05, 0.9, 0.15]];
        for rgb in samples {
            let back = lab_to_linear(linear_to_lab(rgb));
            for i in 0..3 {
                assert!(close(back[i], rgb[i], 1.0e-3), "{rgb:?} -> {back:?}");
            }
        }
    }

    #[test]
    fn oklab_roundtrips_through_linear_rgb() {
        let samples = [
            [0.0, 0.0, 0.0],
            [1.0, 1.0, 1.0],
            [0.5, 0.25, 0.75],
            [0.02, 0.8, 0.3],
        ];
        for rgb in samples {
            let back = oklab_to_linear(linear_to_oklab(rgb));
            for i in 0..3 {
                assert!(
                    close(back[i], rgb[i], 1.0e-4),
                    "oklab roundtrip {rgb:?} -> {back:?}"
                );
            }
        }
        // 白色在 OKLab 下 L ≈ 1，a/b ≈ 0。
        let white = linear_to_oklab([1.0, 1.0, 1.0]);
        assert!(close(white[0], 1.0, 1.0e-3));
        assert!(close(white[1], 0.0, 1.0e-3));
        assert!(close(white[2], 0.0, 1.0e-3));
    }

    #[test]
    fn srgb_oklab_roundtrips_for_midtones() {
        let encoded = [0.4, 0.6, 0.8];
        let back = oklab_to_srgb(srgb_to_oklab(encoded));
        for i in 0..3 {
            assert!(
                close(back[i], encoded[i], 1.0e-4),
                "{encoded:?} -> {back:?}"
            );
        }
    }
}
