//! 示波器与直方图统计：RGB 直方图、RGB 波形图、矢量示波器（供 UI / GPU 绘制）。

use rayon::prelude::*;

use crate::space::srgb_to_linear;

/// 波形图行数（0..255 亮度分级，0 在底部）。
pub const WAVEFORM_ROWS: u32 = 256;
/// 直方图分箱数。
pub const HISTOGRAM_BINS: usize = 256;

/// RGB + 亮度直方图。
/// RGB + 亮度直方图。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbHistogram {
    /// R 通道分箱。
    pub r: [u32; HISTOGRAM_BINS],
    /// G 通道分箱。
    pub g: [u32; HISTOGRAM_BINS],
    /// B 通道分箱。
    pub b: [u32; HISTOGRAM_BINS],
    /// Rec.709 亮度分箱。
    pub luma: [u32; HISTOGRAM_BINS],
    /// 参与统计的像素总数。
    pub total: u64,
}

impl Default for RgbHistogram {
    fn default() -> Self {
        Self {
            r: [0; HISTOGRAM_BINS],
            g: [0; HISTOGRAM_BINS],
            b: [0; HISTOGRAM_BINS],
            luma: [0; HISTOGRAM_BINS],
            total: 0,
        }
    }
}

impl RgbHistogram {
    /// 把分箱计数归一化到 `[0, 1]`（除以最大值；全零时返回全零）。
    pub fn normalized(bins: &[u32; HISTOGRAM_BINS]) -> [f32; HISTOGRAM_BINS] {
        let max = bins.iter().copied().max().unwrap_or(0);
        let mut out = [0.0_f32; HISTOGRAM_BINS];
        if max == 0 {
            return out;
        }
        for (slot, value) in out.iter_mut().zip(bins.iter()) {
            *slot = *value as f32 / max as f32;
        }
        out
    }
}

/// RGB 波形图：每个水平列一个亮度直方图。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waveform {
    /// 列数。
    pub columns: u32,
    /// 行数（固定 [`WAVEFORM_ROWS`]）。
    pub rows: u32,
    /// `columns * rows` 个计数，索引 `column * rows + row`。
    pub bins: Vec<u32>,
}

impl Waveform {
    /// 读取 `(column, row)` 的计数。
    pub fn bin(&self, column: u32, row: u32) -> u32 {
        if column >= self.columns || row >= self.rows {
            return 0;
        }
        self.bins[(column * self.rows + row) as usize]
    }
}

/// 矢量示波器（Cb/Cr 色度平面 2D 直方图）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vectorscope {
    /// 网格边长。
    pub size: u32,
    /// `size * size` 个计数，索引 `x * size + y`。
    pub bins: Vec<u32>,
}

impl Vectorscope {
    /// 读取 `(x, y)` 的计数。
    pub fn bin(&self, x: u32, y: u32) -> u32 {
        if x >= self.size || y >= self.size {
            return 0;
        }
        self.bins[(x * self.size + y) as usize]
    }
}

/// 输入像素切片与尺寸匹配时返回像素总数，否则返回 0。
fn pixel_count(pixels: &[u8], width: u32, height: u32) -> usize {
    let expected = width as usize * height as usize * 4;
    if width == 0 || height == 0 || pixels.len() < expected {
        0
    } else {
        width as usize * height as usize
    }
}

/// Rec.709 亮度（输入为 0..1 的 gamma 编码值）。
fn luma709(r: f32, g: f32, b: f32) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// 计算 RGB + 亮度直方图（`rayon` 按行并行）。
pub fn histogram_rgba8(pixels: &[u8], width: u32, height: u32) -> RgbHistogram {
    if pixel_count(pixels, width, height) == 0 {
        return RgbHistogram::default();
    }
    let stride = width as usize * 4;
    let rows: Vec<RgbHistogram> = (0..height as usize)
        .into_par_iter()
        .map(|row| {
            let mut local = RgbHistogram::default();
            let start = row * stride;
            for px in pixels[start..start + stride].chunks_exact(4) {
                let (r, g, b) = (px[0], px[1], px[2]);
                local.r[r as usize] += 1;
                local.g[g as usize] += 1;
                local.b[b as usize] += 1;
                let luma = luma709(
                    f32::from(r) / 255.0,
                    f32::from(g) / 255.0,
                    f32::from(b) / 255.0,
                );
                let bin = ((luma * 255.0 + 0.5) as usize).min(HISTOGRAM_BINS - 1);
                local.luma[bin] += 1;
                local.total += 1;
            }
            local
        })
        .collect();
    let mut merged = RgbHistogram::default();
    for part in rows {
        merged.total += part.total;
        for i in 0..HISTOGRAM_BINS {
            merged.r[i] += part.r[i];
            merged.g[i] += part.g[i];
            merged.b[i] += part.b[i];
            merged.luma[i] += part.luma[i];
        }
    }
    merged
}

/// 计算 RGB 波形图（按列统计亮度分布，`rayon` 按行并行）。
pub fn waveform_rgba8(pixels: &[u8], width: u32, height: u32, columns: u32) -> Waveform {
    if pixel_count(pixels, width, height) == 0 {
        return Waveform {
            columns: 0,
            rows: WAVEFORM_ROWS,
            bins: Vec::new(),
        };
    }
    let rows = WAVEFORM_ROWS as usize;
    let columns = columns.max(1).min(width) as usize;
    let stride = width as usize * 4;
    let partial: Vec<Vec<u32>> = (0..height as usize)
        .into_par_iter()
        .map(|row| {
            let mut local = vec![0_u32; columns * rows];
            let start = row * stride;
            for (x, px) in pixels[start..start + stride].chunks_exact(4).enumerate() {
                let column = (x * columns / width as usize).min(columns - 1);
                let luma = luma709(
                    f32::from(px[0]) / 255.0,
                    f32::from(px[1]) / 255.0,
                    f32::from(px[2]) / 255.0,
                );
                let level = ((luma * 255.0 + 0.5) as usize).min(rows - 1);
                // 0 级（黑）画在底部。
                local[column * rows + (rows - 1 - level)] += 1;
            }
            local
        })
        .collect();
    let mut bins = vec![0_u32; columns * rows];
    for part in partial {
        for (slot, value) in bins.iter_mut().zip(part) {
            *slot += value;
        }
    }
    Waveform {
        columns: columns as u32,
        rows: WAVEFORM_ROWS,
        bins,
    }
}

/// 计算矢量示波器（BT.601 Cb/Cr 色度平面，`rayon` 按行并行）。
pub fn vectorscope_rgba8(pixels: &[u8], width: u32, height: u32, size: u32) -> Vectorscope {
    let size = size.max(2);
    if pixel_count(pixels, width, height) == 0 {
        return Vectorscope {
            size,
            bins: Vec::new(),
        };
    }
    let grid = size as usize;
    let stride = width as usize * 4;
    let partial: Vec<Vec<u32>> = (0..height as usize)
        .into_par_iter()
        .map(|row| {
            let mut local = vec![0_u32; grid * grid];
            let start = row * stride;
            for px in pixels[start..start + stride].chunks_exact(4) {
                let r = f32::from(px[0]) / 255.0;
                let g = f32::from(px[1]) / 255.0;
                let b = f32::from(px[2]) / 255.0;
                let cb = -0.168_736 * r - 0.331_264 * g + 0.5 * b + 0.5;
                let cr = 0.5 * r - 0.418_688 * g - 0.081_312 * b + 0.5;
                let x = (cb.clamp(0.0, 1.0) * (grid - 1) as f32).round() as usize;
                let y = (cr.clamp(0.0, 1.0) * (grid - 1) as f32).round() as usize;
                local[x * grid + y] += 1;
            }
            local
        })
        .collect();
    let mut bins = vec![0_u32; grid * grid];
    for part in partial {
        for (slot, value) in bins.iter_mut().zip(part) {
            *slot += value;
        }
    }
    Vectorscope { size, bins }
}

/// 图像平均线性亮度（用于仿色拟合的曝光统计）。
pub fn mean_linear_luma(pixels: &[u8], width: u32, height: u32) -> f32 {
    let count = pixel_count(pixels, width, height);
    if count == 0 {
        return 0.0;
    }
    let sum: f64 = pixels[..count * 4]
        .par_chunks_exact(4)
        .map(|px| {
            let r = srgb_to_linear(f32::from(px[0]) / 255.0);
            let g = srgb_to_linear(f32::from(px[1]) / 255.0);
            let b = srgb_to_linear(f32::from(px[2]) / 255.0);
            f64::from(0.2126 * r + 0.7152 * g + 0.0722 * b)
        })
        .sum();
    (sum / count as f64) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..width * height {
            out.extend_from_slice(&color);
        }
        out
    }

    #[test]
    fn histogram_counts_every_pixel() {
        let pixels = solid(4, 3, [10, 20, 30, 255]);
        let hist = histogram_rgba8(&pixels, 4, 3);
        assert_eq!(hist.total, 12);
        assert_eq!(hist.r[10], 12);
        assert_eq!(hist.g[20], 12);
        assert_eq!(hist.b[30], 12);
        let luma = luma709(10.0 / 255.0, 20.0 / 255.0, 30.0 / 255.0);
        let bin = (luma * 255.0 + 0.5) as usize;
        assert_eq!(hist.luma[bin], 12);
        assert_eq!(hist.r.iter().sum::<u32>(), 12);
        let norm = RgbHistogram::normalized(&hist.r);
        assert!((norm[10] - 1.0).abs() < 1.0e-6);
    }

    #[test]
    fn histogram_ignores_mismatched_buffers() {
        let hist = histogram_rgba8(&[0_u8; 4], 4, 4);
        assert_eq!(hist.total, 0);
        assert!(RgbHistogram::normalized(&hist.r).iter().all(|v| *v == 0.0));
        let scope = vectorscope_rgba8(&[], 0, 0, 16);
        assert!(scope.bins.is_empty());
        let wave = waveform_rgba8(&[], 4, 4, 4);
        assert_eq!(wave.columns, 0);
        assert!(wave.bins.is_empty());
    }

    #[test]
    fn waveform_puts_bright_pixels_at_top_row() {
        // 8x2 图像：左半黑、右半白。
        let mut pixels = Vec::new();
        for _ in 0..2 {
            for x in 0..8 {
                if x < 4 {
                    pixels.extend_from_slice(&[0, 0, 0, 255]);
                } else {
                    pixels.extend_from_slice(&[255, 255, 255, 255]);
                }
            }
        }
        let wave = waveform_rgba8(&pixels, 8, 2, 2);
        assert_eq!(wave.columns, 2);
        assert_eq!(wave.rows, WAVEFORM_ROWS);
        // 左列只有黑（底部行），右列只有白（顶部行）。
        assert_eq!(wave.bin(0, WAVEFORM_ROWS - 1), 8);
        assert_eq!(wave.bin(1, 0), 8);
        assert_eq!(wave.bin(0, 0), 0);
        assert_eq!(wave.bin(9, 9), 0);
    }

    #[test]
    fn vectorscope_places_gray_at_center_and_red_off_center() {
        let gray = solid(4, 4, [128, 128, 128, 255]);
        let scope = vectorscope_rgba8(&gray, 4, 4, 33);
        let center = 16_u32;
        assert_eq!(scope.bin(center, center), 16);

        let red = solid(2, 2, [255, 0, 0, 255]);
        let scope = vectorscope_rgba8(&red, 2, 2, 33);
        let peak = scope
            .bins
            .iter()
            .enumerate()
            .max_by_key(|(_, value)| **value)
            .map(|(index, _)| index)
            .expect("peak");
        let (x, y) = ((peak / 33) as u32, (peak % 33) as u32);
        assert_ne!((x, y), (center, center), "红色应偏离色度中心");
        assert_eq!(scope.bins[peak], 4);
    }

    #[test]
    fn mean_linear_luma_is_linearized() {
        let black = solid(2, 2, [0, 0, 0, 255]);
        assert!(mean_linear_luma(&black, 2, 2) < 1.0e-6);
        let white = solid(2, 2, [255, 255, 255, 255]);
        assert!((mean_linear_luma(&white, 2, 2) - 1.0).abs() < 1.0e-4);
        // 中灰 128 的线性亮度远小于 0.5。
        let gray = solid(2, 2, [128, 128, 128, 255]);
        let luma = mean_linear_luma(&gray, 2, 2);
        assert!(luma > 0.2 && luma < 0.25, "luma = {luma}");
        assert_eq!(mean_linear_luma(&[], 0, 0), 0.0);
    }
}
