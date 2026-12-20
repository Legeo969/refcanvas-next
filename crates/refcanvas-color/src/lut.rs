//! 3D LUT 体数据（与冻结契约一致的存储顺序：**R 最慢、B 最快**）。
//!
//! 注意：`.cube` 文件里的采样顺序是「R 最快」，转换在 [`crate::cube`] 中完成，
//! 本模块只负责内存表示与插值。

use thiserror::Error;

/// 支持的最小 LUT 立方体边长。
pub const MIN_LUT_SIZE: u32 = 2;
/// 支持的最大 LUT 立方体边长。
pub const MAX_LUT_SIZE: u32 = 65;
/// 默认 LUT 边长（DaVinci Resolve 常用的 33 点）。
pub const DEFAULT_LUT_SIZE: u32 = 33;

/// LUT 构造 / 校验错误。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LutError {
    /// 边长越界。
    #[error("LUT size {0} is out of range ({MIN_LUT_SIZE}..={MAX_LUT_SIZE})")]
    InvalidSize(u32),
    /// 数据点数与边长不符。
    #[error("LUT expects {expected} entries for size {size}, got {actual}")]
    EntryCount {
        /// 边长。
        size: u32,
        /// 期望条目数 `size^3`。
        expected: usize,
        /// 实际条目数。
        actual: usize,
    },
}

/// 三维 LUT 体数据。
///
/// `data` 按 **R 最慢、B 最快** 排列：`index = (r * size + g) * size + b`。
#[derive(Debug, Clone, PartialEq)]
pub struct LutVolume {
    size: u32,
    data: Vec<[f32; 3]>,
}

impl LutVolume {
    /// 由已有数据构造并校验长度。
    pub fn new(size: u32, data: Vec<[f32; 3]>) -> Result<Self, LutError> {
        if !(MIN_LUT_SIZE..=MAX_LUT_SIZE).contains(&size) {
            return Err(LutError::InvalidSize(size));
        }
        let expected = (size as usize).pow(3);
        if data.len() != expected {
            return Err(LutError::EntryCount {
                size,
                expected,
                actual: data.len(),
            });
        }
        Ok(Self { size, data })
    }

    /// 按节点回调填充（`r` 最外层、`b` 最内层，与存储顺序一致）。
    pub fn filled(
        size: u32,
        mut node: impl FnMut(f32, f32, f32) -> [f32; 3],
    ) -> Result<Self, LutError> {
        if !(MIN_LUT_SIZE..=MAX_LUT_SIZE).contains(&size) {
            return Err(LutError::InvalidSize(size));
        }
        let n = size as usize;
        let step = 1.0 / (size - 1) as f32;
        let mut data = Vec::with_capacity(n * n * n);
        for r in 0..n {
            for g in 0..n {
                for b in 0..n {
                    data.push(node(r as f32 * step, g as f32 * step, b as f32 * step));
                }
            }
        }
        Ok(Self { size, data })
    }

    /// 单位 LUT（输出 = 输入）。
    pub fn identity(size: u32) -> Self {
        // 单位映射对任意合法尺寸都存在；失败只可能是尺寸越界，此时回退到默认 33 点。
        Self::filled(size, |r, g, b| [r, g, b]).unwrap_or_else(|_| {
            Self::filled(DEFAULT_LUT_SIZE, |r, g, b| [r, g, b]).unwrap_or_else(|_| Self {
                size: MIN_LUT_SIZE,
                data: vec![[0.0; 3]; (MIN_LUT_SIZE as usize).pow(3)],
            })
        })
    }

    /// 立方体边长。
    pub fn size(&self) -> u32 {
        self.size
    }

    /// 采样条目数（`size^3`）。
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// 是否为空（合法 LUT 永远非空，仅用于 lint 对称）。
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// 原始数据（R 最慢、B 最快）。
    pub fn data(&self) -> &[[f32; 3]] {
        &self.data
    }

    /// 取出底层数据。
    pub fn into_data(self) -> Vec<[f32; 3]> {
        self.data
    }

    /// 节点索引（`r` / `g` / `b` 为整数格点坐标，越界时夹紧）。
    pub fn index(&self, r: u32, g: u32, b: u32) -> usize {
        let last = self.size - 1;
        let (r, g, b) = (r.min(last), g.min(last), b.min(last));
        ((r * self.size + g) * self.size + b) as usize
    }

    /// 读取整数格点值。
    pub fn node(&self, r: u32, g: u32, b: u32) -> [f32; 3] {
        self.data[self.index(r, g, b)]
    }

    /// 三线性插值采样（输入夹紧到 `[0, 1]`），与 GPU 硬件三线性采样等价。
    pub fn sample(&self, rgb: [f32; 3]) -> [f32; 3] {
        let last = (self.size - 1) as f32;
        let mut coord = [0.0_f32; 3];
        for i in 0..3 {
            coord[i] = rgb[i].clamp(0.0, 1.0) * last;
        }
        let mut lo = [0_u32; 3];
        let mut frac = [0.0_f32; 3];
        for i in 0..3 {
            let floor = coord[i].floor();
            lo[i] = (floor as u32).min(self.size - 1);
            frac[i] = coord[i] - floor;
        }
        let hi = [
            (lo[0] + 1).min(self.size - 1),
            (lo[1] + 1).min(self.size - 1),
            (lo[2] + 1).min(self.size - 1),
        ];
        let mut out = [0.0_f32; 3];
        for (ri, wr) in [(lo[0], 1.0 - frac[0]), (hi[0], frac[0])] {
            for (gi, wg) in [(lo[1], 1.0 - frac[1]), (hi[1], frac[1])] {
                for (bi, wb) in [(lo[2], 1.0 - frac[2]), (hi[2], frac[2])] {
                    let w = wr * wg * wb;
                    let v = self.node(ri, gi, bi);
                    for c in 0..3 {
                        out[c] += v[c] * w;
                    }
                }
            }
        }
        out
    }

    /// 是否为（容差内的）单位 LUT。
    pub fn is_identity(&self, tolerance: f32) -> bool {
        let last = (self.size - 1) as f32;
        let step = 1.0 / last;
        self.data.iter().enumerate().all(|(index, value)| {
            let n = self.size as usize;
            let r = (index / (n * n)) as f32 * step;
            let g = (index / n % n) as f32 * step;
            let b = (index % n) as f32 * step;
            (value[0] - r).abs() <= tolerance
                && (value[1] - g).abs() <= tolerance
                && (value[2] - b).abs() <= tolerance
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_volume_is_identity_and_indexed_r_slowest() {
        let lut = LutVolume::identity(3);
        assert_eq!(lut.size(), 3);
        assert_eq!(lut.len(), 27);
        assert!(lut.is_identity(0.0));
        // r 最慢、b 最快：index(1,0,0) = 9，index(0,0,1) = 1。
        assert_eq!(lut.index(1, 0, 0), 9);
        assert_eq!(lut.index(0, 0, 1), 1);
        assert_eq!(lut.data()[9], [0.5, 0.0, 0.0]);
        assert_eq!(lut.data()[1], [0.0, 0.0, 0.5]);
    }

    #[test]
    fn new_rejects_bad_size_and_length() {
        assert_eq!(LutVolume::new(1, vec![]), Err(LutError::InvalidSize(1)));
        assert_eq!(
            LutVolume::new(66, vec![[0.0; 3]; 66 * 66 * 66]),
            Err(LutError::InvalidSize(66))
        );
        assert_eq!(
            LutVolume::new(3, vec![[0.0; 3]; 26]),
            Err(LutError::EntryCount {
                size: 3,
                expected: 27,
                actual: 26
            })
        );
    }

    #[test]
    fn trilinear_sampling_matches_linear_ramp() {
        // 2 点 LUT：out = 0.5 * in + 0.25（线性映射，插值后应精确成立）。
        let lut = LutVolume::filled(2, |r, g, b| {
            [0.5 * r + 0.25, 0.5 * g + 0.25, 0.5 * b + 0.25]
        })
        .expect("2 point lut");
        for step in 0..=10 {
            let t = step as f32 / 10.0;
            let out = lut.sample([t, 1.0 - t, 0.5]);
            assert!((out[0] - (0.5 * t + 0.25)).abs() < 1.0e-5, "{out:?}");
            assert!(
                (out[1] - (0.5 * (1.0 - t) + 0.25)).abs() < 1.0e-5,
                "{out:?}"
            );
            assert!((out[2] - 0.5).abs() < 1.0e-5, "{out:?}");
        }
        // 越界输入被夹紧。
        assert_eq!(lut.sample([-5.0, 5.0, 0.0]), [0.25, 0.75, 0.25]);
    }

    #[test]
    fn sample_reproduces_lattice_nodes_exactly() {
        let lut = LutVolume::filled(5, |r, g, b| [r * r, g, 1.0 - b]).expect("lut");
        let step = 0.25;
        for r in 0..5 {
            for g in 0..5 {
                for b in 0..5 {
                    let input = [r as f32 * step, g as f32 * step, b as f32 * step];
                    let out = lut.sample(input);
                    let expected = lut.node(r, g, b);
                    for c in 0..3 {
                        assert!(
                            (out[c] - expected[c]).abs() < 1.0e-5,
                            "{input:?} -> {out:?}"
                        );
                    }
                }
            }
        }
    }
}
