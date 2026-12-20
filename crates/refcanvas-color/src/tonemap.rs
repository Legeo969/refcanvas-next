//! 实时曝光（EV）、Gamma 与色调映射模式。
//!
//! 同一套数学定义同时供 CPU（单元测试 / 离线导出）与 GPU 着色器使用，
//! 数值必须与 `refcanvas-render` 的 WGSL 实现逐式对应。
//!
//! **HDR 零截断原则**：本模块的输出永不夹紧到 `[0, 1]`；是否夹紧由调用方
//! 按目标（scRGB 线性交换链 / SDR sRGB 交换链）决定。

/// 色调映射模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ToneMapMode {
    /// 线性直通（HDR 高光不做压缩）。
    #[default]
    Linear,
    /// ACES Filmic（Narkowicz 拟合）。
    Aces,
    /// Reinhard `x / (1 + x)`。
    Reinhard,
}

impl ToneMapMode {
    /// 传给着色器 uniform 的整数编码。
    pub const fn as_u32(self) -> u32 {
        match self {
            Self::Linear => 0,
            Self::Aces => 1,
            Self::Reinhard => 2,
        }
    }

    /// 从着色器 uniform 编码还原（未知值回退 [`ToneMapMode::Linear`]）。
    pub const fn from_u32(value: u32) -> Self {
        match value {
            1 => Self::Aces,
            2 => Self::Reinhard,
            _ => Self::Linear,
        }
    }

    /// 中文界面标签。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Linear => "线性直通",
            Self::Aces => "ACES",
            Self::Reinhard => "Reinhard",
        }
    }
}

/// 实时曝光 / Gamma / 色调映射设置。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExposureSettings {
    /// 曝光补偿（EV，`0.0` 为不调整，`+1.0` 等于亮度翻倍）。
    pub ev: f32,
    /// 显示 Gamma（`1.0` 为不调整，仅对 SDR 输出生效）。
    pub gamma: f32,
    /// 色调映射模式。
    pub mode: ToneMapMode,
}

impl Default for ExposureSettings {
    fn default() -> Self {
        Self {
            ev: 0.0,
            gamma: 1.0,
            mode: ToneMapMode::Linear,
        }
    }
}

impl ExposureSettings {
    /// 创建曝光设置（Gamma 固定 `1.0`，需要时用 [`ExposureSettings::with_gamma`] 调整）。
    pub const fn new(ev: f32, mode: ToneMapMode) -> Self {
        Self {
            ev,
            gamma: 1.0,
            mode,
        }
    }

    /// 设置 Gamma（小于等于 0 时按 `1.0` 处理）。
    pub fn with_gamma(mut self, gamma: f32) -> Self {
        self.gamma = if gamma > 0.0 { gamma } else { 1.0 };
        self
    }

    /// 线性曝光倍率 `2^EV`。
    pub fn exposure_scale(&self) -> f32 {
        2.0_f32.powf(self.ev)
    }

    /// 线性输入 -> 曝光 -> 色调映射 -> Gamma（不夹紧）。
    pub fn apply(&self, rgb: [f32; 3]) -> [f32; 3] {
        let scale = self.exposure_scale();
        let exposed = [rgb[0] * scale, rgb[1] * scale, rgb[2] * scale];
        let mapped = match self.mode {
            ToneMapMode::Linear => exposed,
            ToneMapMode::Aces => aces_filmic(exposed),
            ToneMapMode::Reinhard => reinhard(exposed),
        };
        apply_gamma(mapped, self.gamma)
    }
}

/// ACES Filmic 曲线（Krzysztof Narkowicz 拟合，与 WGSL 实现一致）。
pub fn aces_filmic(rgb: [f32; 3]) -> [f32; 3] {
    const A: f32 = 2.51;
    const B: f32 = 0.03;
    const C: f32 = 2.43;
    const D: f32 = 0.59;
    const E: f32 = 0.14;
    let curve = |x: f32| ((x * (A * x + B)) / (x * (C * x + D) + E)).max(0.0);
    [curve(rgb[0]), curve(rgb[1]), curve(rgb[2])]
}

/// Reinhard 色调映射 `x / (1 + x)`。
pub fn reinhard(rgb: [f32; 3]) -> [f32; 3] {
    let curve = |x: f32| {
        let x = x.max(0.0);
        x / (1.0 + x)
    };
    [curve(rgb[0]), curve(rgb[1]), curve(rgb[2])]
}

/// 应用显示 Gamma：`pow(x, 1 / gamma)`，`gamma <= 0` 时原样返回。
pub fn apply_gamma(rgb: [f32; 3], gamma: f32) -> [f32; 3] {
    if gamma.is_nan() || gamma <= 0.0 || (gamma - 1.0).abs() < f32::EPSILON {
        return rgb;
    }
    let inv = 1.0 / gamma;
    let curve = |x: f32| {
        if x <= 0.0 { 0.0 } else { x.powf(inv) }
    };
    [curve(rgb[0]), curve(rgb[1]), curve(rgb[2])]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32, tol: f32) -> bool {
        (a - b).abs() <= tol
    }

    #[test]
    fn default_is_neutral_passthrough() {
        let settings = ExposureSettings::default();
        assert_eq!(settings.ev, 0.0);
        assert_eq!(settings.gamma, 1.0);
        assert_eq!(settings.mode, ToneMapMode::Linear);
        assert!(close(settings.exposure_scale(), 1.0, 1.0e-6));
        let hdr = [2.5, 0.25, 8.0];
        assert_eq!(settings.apply(hdr), hdr, "线性直通必须保留 > 1.0 高光");
    }

    #[test]
    fn ev_doubles_linear_value() {
        let settings = ExposureSettings::new(1.0, ToneMapMode::Linear);
        assert!(close(settings.exposure_scale(), 2.0, 1.0e-6));
        let out = settings.apply([0.5, 0.25, 0.125]);
        assert!(close(out[0], 1.0, 1.0e-6));
        assert!(close(out[1], 0.5, 1.0e-6));
        assert!(close(out[2], 0.25, 1.0e-6));

        let minus = ExposureSettings::new(-2.0, ToneMapMode::Linear);
        assert!(close(minus.exposure_scale(), 0.25, 1.0e-6));
    }

    #[test]
    fn linear_passthrough_never_clamps_above_one() {
        let settings = ExposureSettings::new(0.0, ToneMapMode::Linear);
        let out = settings.apply([16.0, 4.0, 1.5]);
        assert_eq!(out, [16.0, 4.0, 1.5]);
    }

    #[test]
    fn aces_compresses_highlights_but_stays_below_one() {
        let out = aces_filmic([1.0, 4.0, 64.0]);
        assert!(out[0] > 0.7 && out[0] < 1.0, "aces(1.0) = {}", out[0]);
        assert!(out[1] > out[0], "更亮输入应映射到更亮输出");
        // ACES 拟合曲线渐近值约 1.03，高光被压缩但允许略超 1.0。
        assert!(out[2] > out[1] && out[2] < 1.1, "aces(64) = {}", out[2]);
    }

    #[test]
    fn reinhard_maps_one_to_half_and_is_monotonic() {
        let out = reinhard([1.0, 2.0, 0.0]);
        assert!(close(out[0], 0.5, 1.0e-6));
        assert!(close(out[1], 2.0 / 3.0, 1.0e-6));
        assert!(close(out[2], 0.0, 1.0e-6));
        assert!(out[1] > out[0]);
    }

    #[test]
    fn gamma_two_encodes_square_root() {
        let out = apply_gamma([0.25, 1.0, 0.0], 2.0);
        assert!(close(out[0], 0.5, 1.0e-6));
        assert!(close(out[1], 1.0, 1.0e-6));
        assert!(close(out[2], 0.0, 1.0e-6));
        // gamma <= 0 时原样返回，不得产生 NaN。
        assert_eq!(apply_gamma([0.25, 0.5, 0.75], 0.0), [0.25, 0.5, 0.75]);
        assert_eq!(apply_gamma([0.25, 0.5, 0.75], -1.0), [0.25, 0.5, 0.75]);
    }

    #[test]
    fn tonemap_mode_roundtrips_through_u32() {
        for mode in [
            ToneMapMode::Linear,
            ToneMapMode::Aces,
            ToneMapMode::Reinhard,
        ] {
            assert_eq!(ToneMapMode::from_u32(mode.as_u32()), mode);
            assert!(!mode.label().is_empty());
        }
        assert_eq!(ToneMapMode::from_u32(99), ToneMapMode::Linear);
    }

    #[test]
    fn apply_combines_exposure_tonemap_and_gamma() {
        let settings = ExposureSettings::new(1.0, ToneMapMode::Reinhard).with_gamma(2.0);
        // 0.25 * 2 = 0.5 -> reinhard(0.5) = 1/3 -> sqrt(1/3) ≈ 0.5774
        let out = settings.apply([0.25, 0.25, 0.25]);
        assert!(close(out[0], (1.0_f32 / 3.0).sqrt(), 1.0e-5), "{:?}", out);
        // with_gamma 对非正值回退 1.0。
        assert_eq!(ExposureSettings::default().with_gamma(0.0).gamma, 1.0);
    }
}
