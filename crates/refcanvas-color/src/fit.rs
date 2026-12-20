//! 参考图仿色拟合：以 OKLab 统计（亮度 CDF + 色度均值/方差）把源图分布映射到参考图分布，
//! 生成 `33³` / `65³` 3D LUT。全部计算在 `rayon` 线程池上按 R 切片并行。

use rayon::prelude::*;
use thiserror::Error;

use crate::lut::{DEFAULT_LUT_SIZE, LutError, LutVolume, MAX_LUT_SIZE, MIN_LUT_SIZE};
use crate::space::{
    linear_to_oklab, linear_to_srgb, oklab_to_linear, srgb_to_linear, srgb_to_oklab,
};

/// 仿色拟合错误。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FitError {
    /// 源图或参考图没有可用像素。
    #[error("cannot fit a color match from an empty image")]
    EmptyImage,
    /// 像素缓冲区与宽高不匹配。
    #[error("pixel buffer holds {actual} bytes but {width}x{height} RGBA8 needs {expected}")]
    BufferSize {
        /// 宽。
        width: u32,
        /// 高。
        height: u32,
        /// 期望字节数。
        expected: usize,
        /// 实际字节数。
        actual: usize,
    },
    /// LUT 边长越界。
    #[error(transparent)]
    Lut(#[from] LutError),
}

/// 待拟合的 RGBA8 图像视图。
#[derive(Debug, Clone, Copy)]
pub struct RgbaImageView<'a> {
    /// 像素宽度。
    pub width: u32,
    /// 像素高度。
    pub height: u32,
    /// RGBA8 行主序像素。
    pub pixels: &'a [u8],
}

impl<'a> RgbaImageView<'a> {
    /// 构造并校验像素缓冲区长度。
    pub fn new(width: u32, height: u32, pixels: &'a [u8]) -> Result<Self, FitError> {
        let expected = width as usize * height as usize * 4;
        if width == 0 || height == 0 || pixels.len() < expected {
            return Err(if pixels.len() < expected && width > 0 && height > 0 {
                FitError::BufferSize {
                    width,
                    height,
                    expected,
                    actual: pixels.len(),
                }
            } else {
                FitError::EmptyImage
            });
        }
        Ok(Self {
            width,
            height,
            pixels: &pixels[..expected],
        })
    }
}

/// 拟合参数。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FitOptions {
    /// 输出 LUT 边长（推荐 33 或 65）。
    pub lut_size: u32,
    /// 色度（a/b）迁移强度 `0.0..=1.0`。
    pub chroma_strength: f32,
    /// 与单位 LUT 的混合强度 `0.0..=1.0`。
    pub strength: f32,
}

impl Default for FitOptions {
    fn default() -> Self {
        Self {
            lut_size: DEFAULT_LUT_SIZE,
            chroma_strength: 1.0,
            strength: 1.0,
        }
    }
}

/// OKLab 统计量（亮度 CDF + 色度均值 / 标准差）。
struct OklabStats {
    l_cdf: [f32; 256],
    a_mean: f32,
    a_std: f32,
    b_mean: f32,
    b_std: f32,
}

fn collect_stats(image: &RgbaImageView<'_>) -> OklabStats {
    let mut hist = [0_u32; 256];
    let mut sum_a = 0.0_f64;
    let mut sum_b = 0.0_f64;
    let mut sum_a2 = 0.0_f64;
    let mut sum_b2 = 0.0_f64;
    let mut count = 0_u64;
    for px in image.pixels.chunks_exact(4) {
        let lab = srgb_to_oklab([
            f32::from(px[0]) / 255.0,
            f32::from(px[1]) / 255.0,
            f32::from(px[2]) / 255.0,
        ]);
        let l = lab[0].clamp(0.0, 1.0);
        hist[((l * 255.0 + 0.5) as usize).min(255)] += 1;
        sum_a += f64::from(lab[1]);
        sum_b += f64::from(lab[2]);
        sum_a2 += f64::from(lab[1]) * f64::from(lab[1]);
        sum_b2 += f64::from(lab[2]) * f64::from(lab[2]);
        count += 1;
    }
    let count = count.max(1) as f64;
    let a_mean = (sum_a / count) as f32;
    let b_mean = (sum_b / count) as f32;
    let a_var = (sum_a2 / count - f64::from(a_mean) * f64::from(a_mean)).max(0.0);
    let b_var = (sum_b2 / count - f64::from(b_mean) * f64::from(b_mean)).max(0.0);
    let total = hist.iter().sum::<u32>().max(1) as f32;
    let mut cdf = [0.0_f32; 256];
    let mut acc = 0.0_f32;
    for (slot, value) in cdf.iter_mut().zip(hist.iter()) {
        acc += *value as f32 / total;
        *slot = acc;
    }
    OklabStats {
        l_cdf: cdf,
        a_mean,
        a_std: a_var.sqrt() as f32,
        b_mean,
        b_std: b_var.sqrt() as f32,
    }
}

/// 正向 CDF：给定亮度值 `value`（`0..=1`），返回累计概率（线性插值）。
fn cdf_probability(cdf: &[f32; 256], value: f32) -> f32 {
    let x = value.clamp(0.0, 1.0) * (cdf.len() - 1) as f32;
    let lo = (x.floor() as usize).min(cdf.len() - 1);
    let hi = (lo + 1).min(cdf.len() - 1);
    let frac = x - lo as f32;
    cdf[lo] + (cdf[hi] - cdf[lo]) * frac
}

/// 反向 CDF：给定累计概率 `p`（`0..=1`），返回对应亮度值（线性插值）。
fn cdf_inverse(cdf: &[f32; 256], p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    let last = (cdf.len() - 1) as f32;
    let mut prev = 0.0_f32;
    for (index, value) in cdf.iter().enumerate() {
        if *value >= p {
            let span = *value - prev;
            let frac = if span > 1.0e-9 {
                (p - prev) / span
            } else {
                0.0
            };
            return (index as f32 - 1.0 + frac).max(0.0) / last;
        }
        prev = *value;
    }
    1.0
}

/// 基于参考图统计拟合仿色 LUT。
///
/// 映射步骤（每个格点）：
/// 1. sRGB 编码值 -> 线性 -> OKLab；
/// 2. 亮度 `L` 走源/参考 CDF 的分位数匹配（直方图规定化）；
/// 3. 色度 `a`/`b` 按参考/源的均值与标准差线性重映射（受 `chroma_strength` 控制）；
/// 4. 回到线性 -> sRGB 编码并夹紧到 `[0, 1]`，再按 `strength` 与单位映射混合。
pub fn fit_color_match(
    source: &RgbaImageView<'_>,
    reference: &RgbaImageView<'_>,
    options: FitOptions,
) -> Result<LutVolume, FitError> {
    let size = options.lut_size;
    if !(MIN_LUT_SIZE..=MAX_LUT_SIZE).contains(&size) {
        return Err(FitError::Lut(LutError::InvalidSize(size)));
    }
    if source.width == 0 || source.height == 0 || reference.width == 0 || reference.height == 0 {
        return Err(FitError::EmptyImage);
    }
    let src = collect_stats(source);
    let r#ref = collect_stats(reference);
    let chroma_strength = options.chroma_strength.clamp(0.0, 1.0);
    let strength = options.strength.clamp(0.0, 1.0);
    let a_gain = if src.a_std > 1.0e-4 {
        r#ref.a_std / src.a_std
    } else {
        1.0
    };
    let b_gain = if src.b_std > 1.0e-4 {
        r#ref.b_std / src.b_std
    } else {
        1.0
    };

    let n = size as usize;
    let step = 1.0 / (size - 1) as f32;
    // 按 r 切片并行：每片负责 n*n 个格点，最后按 r 顺序拼接（保持 R 最慢、B 最快）。
    let rows: Vec<Vec<[f32; 3]>> = (0..n)
        .into_par_iter()
        .map(|r| {
            let mut slice = Vec::with_capacity(n * n);
            let red = r as f32 * step;
            for g in 0..n {
                let green = g as f32 * step;
                for b in 0..n {
                    let blue = b as f32 * step;
                    let lab = linear_to_oklab([
                        srgb_to_linear(red),
                        srgb_to_linear(green),
                        srgb_to_linear(blue),
                    ]);
                    let l_src = lab[0].clamp(0.0, 1.0);
                    let quantile = cdf_probability(&src.l_cdf, l_src);
                    let l_new = cdf_inverse(&r#ref.l_cdf, quantile);
                    let a_new = lab[1]
                        + chroma_strength
                            * ((lab[1] - src.a_mean) * a_gain - lab[1] + r#ref.a_mean);
                    let b_new = lab[2]
                        + chroma_strength
                            * ((lab[2] - src.b_mean) * b_gain - lab[2] + r#ref.b_mean);
                    let linear = oklab_to_linear([l_new, a_new, b_new]);
                    let mapped = [
                        linear_to_srgb(linear[0]).clamp(0.0, 1.0),
                        linear_to_srgb(linear[1]).clamp(0.0, 1.0),
                        linear_to_srgb(linear[2]).clamp(0.0, 1.0),
                    ];
                    let identity = [red, green, blue];
                    slice.push([
                        identity[0] + (mapped[0] - identity[0]) * strength,
                        identity[1] + (mapped[1] - identity[1]) * strength,
                        identity[2] + (mapped[2] - identity[2]) * strength,
                    ]);
                }
            }
            slice
        })
        .collect();
    let data: Vec<[f32; 3]> = rows.into_iter().flatten().collect();
    Ok(LutVolume::new(size, data)?)
}

/// 便捷入口：由两份 RGBA8 像素直接生成 LUT（`lut_size` 通常为 33 或 65）。
pub fn fit_color_match_rgba8(
    source: &[u8],
    source_size: [u32; 2],
    reference: &[u8],
    reference_size: [u32; 2],
    lut_size: u32,
) -> Result<LutVolume, FitError> {
    let source = RgbaImageView::new(source_size[0], source_size[1], source)?;
    let reference = RgbaImageView::new(reference_size[0], reference_size[1], reference)?;
    fit_color_match(
        &source,
        &reference,
        FitOptions {
            lut_size,
            ..FitOptions::default()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(width: u32, height: u32, shift: u8, tint: [i16; 3]) -> Vec<u8> {
        let mut out = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..height {
            for x in 0..width {
                let base = (x * 255 / width.max(1)) as i16;
                let r = (base + i16::from(shift) + tint[0]).clamp(0, 255) as u8;
                let g = (base + i16::from(shift) + tint[1]).clamp(0, 255) as u8;
                let b = (base + i16::from(shift) + tint[2]).clamp(0, 255) as u8;
                out.extend_from_slice(&[r, g, b, 255]);
            }
        }
        out
    }

    #[test]
    fn image_view_rejects_bad_buffers() {
        assert!(matches!(
            RgbaImageView::new(2, 2, &[0_u8; 4]),
            Err(FitError::BufferSize {
                expected: 16,
                actual: 4,
                ..
            })
        ));
        assert!(matches!(
            RgbaImageView::new(0, 2, &[]),
            Err(FitError::EmptyImage)
        ));
    }

    #[test]
    fn fitting_identical_images_yields_near_identity_lut() {
        let pixels = ramp(64, 8, 0, [0, 0, 0]);
        let image = RgbaImageView::new(64, 8, &pixels).expect("view");
        let lut = fit_color_match(&image, &image, FitOptions::default()).expect("fit");
        assert_eq!(lut.size(), DEFAULT_LUT_SIZE);
        assert_eq!(lut.len(), 33 * 33 * 33);
        // 统计匹配在相同分布上应接近恒等（含分箱量化误差）。
        for v in lut.data() {
            assert!(v.iter().all(|c| (0.0..=1.0).contains(c)), "{v:?}");
        }
        let mid = lut.sample([0.5, 0.5, 0.5]);
        assert!(
            (mid[0] - 0.5).abs() < 0.05,
            "identity fit should keep mid gray, got {mid:?}"
        );
    }

    #[test]
    fn brighter_reference_lifts_midtones() {
        let source = ramp(64, 8, 0, [0, 0, 0]);
        let reference = ramp(64, 8, 60, [0, 0, 0]);
        let lut = fit_color_match_rgba8(&source, [64, 8], &reference, [64, 8], 33).expect("fit");
        let input = [0.35, 0.35, 0.35];
        let out = lut.sample(input);
        assert!(
            out[0] > input[0] + 0.05,
            "reference 更亮时中灰应被提亮: {input:?} -> {out:?}"
        );
        assert!(out.iter().all(|c| (0.0..=1.0).contains(c)));
    }

    #[test]
    fn zero_strength_returns_identity_lut() {
        let source = ramp(32, 4, 0, [10, -10, 0]);
        let reference = ramp(32, 4, 40, [0, 20, -20]);
        let src = RgbaImageView::new(32, 4, &source).expect("view");
        let dst = RgbaImageView::new(32, 4, &reference).expect("view");
        let lut = fit_color_match(
            &src,
            &dst,
            FitOptions {
                lut_size: 17,
                chroma_strength: 1.0,
                strength: 0.0,
            },
        )
        .expect("fit");
        assert!(lut.is_identity(1.0e-5));
    }

    #[test]
    fn rejects_invalid_lut_size() {
        let pixels = ramp(8, 2, 0, [0, 0, 0]);
        let image = RgbaImageView::new(8, 2, &pixels).expect("view");
        let err = fit_color_match(
            &image,
            &image,
            FitOptions {
                lut_size: 100,
                ..FitOptions::default()
            },
        )
        .expect_err("size 100 must be rejected");
        assert_eq!(err, FitError::Lut(LutError::InvalidSize(100)));
    }

    #[test]
    fn cdf_forward_and_inverse_roundtrip() {
        let mut cdf = [0.0_f32; 256];
        for (index, slot) in cdf.iter_mut().enumerate() {
            *slot = (index as f32 + 1.0) / 256.0;
        }
        // 均匀分布：CDF 与反 CDF 应互为逆运算。
        for step in 1..=9 {
            let value = step as f32 / 10.0;
            let p = cdf_probability(&cdf, value);
            let back = cdf_inverse(&cdf, p);
            assert!((back - value).abs() < 0.02, "{value} -> {p} -> {back}");
        }
        assert!(cdf_probability(&cdf, 0.0) <= 0.01);
        assert!(cdf_probability(&cdf, 1.0) >= 0.99);
        assert!(cdf_inverse(&cdf, 0.0) <= 0.01);
        assert!(cdf_inverse(&cdf, 1.0) >= 0.99);
    }
}
