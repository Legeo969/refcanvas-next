//! 原生 scRGB 10-bit HDR 管线（M3-T2）：交换链色彩空间选择、SDR 白点倍率与 egui 合成。
//!
//! 约定（执行计划书 2.5 条「HDR 管线零截断原则」）：
//! - HDR 模式下交换链使用 `Rgba16Float` + [`wgpu::SurfaceColorSpace::ExtendedSrgbLinear`]（scRGB 线性），
//!   写入的数值是线性光，`1.0` 对应 `sdr_white_nits`，高光可以大于 `1.0`；
//! - SDR 图片与 `egui` UI 统一乘以 [`HdrConfig::sdr_white_level`]，HDR/EXR 纹理保持线性高亮直通；
//! - 关闭 HDR 时无缝回退标准 sRGB 交换链（倍率恒为 `1.0`）。

pub mod composite;
pub mod exposure;
pub mod lut;

pub use composite::{EGUI_OFFSCREEN_FORMAT, EguiComposite};
pub use exposure::{ExposureSettings, ToneMapMode};
pub use lut::{GpuLut, LUT_BIND_GROUP_INDEX, lut_bind_group_layout, lut_volume_to_rgba16f_bytes};

/// SDR 参考白（nits）。
pub const SDR_WHITE_NITS: f32 = 80.0;
/// HDR 输出使用的交换链格式（scRGB 线性）。
pub const HDR_SURFACE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// HDR 输出使用的交换链色彩空间。
pub const HDR_SURFACE_COLOR_SPACE: wgpu::SurfaceColorSpace =
    wgpu::SurfaceColorSpace::ExtendedSrgbLinear;

/// 显示器 HDR 配置。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HdrConfig {
    /// 是否启用 scRGB 线性 HDR 输出。
    pub hdr_enabled: bool,
    /// SDR 内容白点倍率（`sdr_white_nits / 80.0`），SDR 模式下恒为 `1.0`。
    pub sdr_white_level: f32,
    /// 显示器峰值亮度（nits）。
    pub max_luminance_nits: f32,
}

impl Default for HdrConfig {
    fn default() -> Self {
        Self {
            hdr_enabled: false,
            sdr_white_level: 1.0,
            max_luminance_nits: SDR_WHITE_NITS,
        }
    }
}

impl HdrConfig {
    /// SDR 默认配置（倍率 1.0）。
    pub fn sdr() -> Self {
        Self::default()
    }

    /// 构造 HDR 配置并夹紧非法数值。
    pub fn hdr(sdr_white_level: f32, max_luminance_nits: f32) -> Self {
        Self {
            hdr_enabled: true,
            sdr_white_level: clamp_white_level(sdr_white_level),
            max_luminance_nits: if max_luminance_nits.is_finite() && max_luminance_nits > 0.0 {
                max_luminance_nits
            } else {
                SDR_WHITE_NITS
            },
        }
    }

    /// 由 `refcanvas-win` 的显示器探测结果（`BackendEvent::DisplayHdrChanged`）构造。
    ///
    /// 非 HDR 显示器一律回退倍率 `1.0`。
    pub fn from_display(
        is_hdr: bool,
        sdr_white_level_multiplier: f32,
        max_luminance_nits: f32,
    ) -> Self {
        if is_hdr {
            Self::hdr(sdr_white_level_multiplier, max_luminance_nits)
        } else {
            Self::sdr()
        }
    }

    /// 只更新白点倍率（例如用户拖动 Windows「SDR 内容亮度」滑块）。
    pub fn with_white_level(self, sdr_white_level: f32) -> Self {
        if !self.hdr_enabled {
            return self;
        }
        Self {
            sdr_white_level: clamp_white_level(sdr_white_level),
            ..self
        }
    }

    /// 当前交换链是否必须支持 `Rgba16Float` + `ExtendedSrgbLinear`。
    pub fn requires_scrgb(&self) -> bool {
        self.hdr_enabled
    }

    /// 该 surface 能力是否支持 scRGB 线性输出。
    pub fn hdr_capable(caps: &wgpu::SurfaceCapabilities) -> bool {
        caps.color_spaces(HDR_SURFACE_FORMAT)
            .contains(wgpu::SurfaceColorSpaces::EXTENDED_SRGB_LINEAR)
    }

    /// 由 `wgpu` 的 surface HDR 信息推导配置（`surface.display_hdr_info`）。
    ///
    /// Windows 在 SDR 模式下固定上报 `sdr_white_nits = 80`，开启 HDR 后该值随
    /// 「SDR 内容亮度」滑块变化，因此以 `sdr_white_nits > 80` 判定当前处于 HDR 模式。
    pub fn from_surface(surface: &wgpu::Surface<'static>, adapter: &wgpu::Adapter) -> Self {
        let caps = surface.get_capabilities(adapter);
        if !Self::hdr_capable(&caps) {
            return Self::sdr();
        }
        let info = surface.display_hdr_info(adapter);
        let sdr_white_nits = info
            .luminance
            .and_then(|luminance| luminance.sdr_white_nits)
            .unwrap_or(SDR_WHITE_NITS);
        let max_nits = info
            .luminance
            .and_then(|luminance| luminance.max_nits)
            .unwrap_or(SDR_WHITE_NITS);
        if sdr_white_nits > SDR_WHITE_NITS + 0.5 {
            Self::hdr(sdr_white_nits / SDR_WHITE_NITS, max_nits)
        } else {
            Self::sdr()
        }
    }
}

fn clamp_white_level(level: f32) -> f32 {
    if level.is_finite() {
        level.clamp(0.5, 20.0)
    } else {
        1.0
    }
}

/// 选择交换链格式与色彩空间。
///
/// 请求 HDR 且 surface 支持 `Rgba16Float` + `ExtendedSrgbLinear` 时返回
/// `(Rgba16Float, ExtendedSrgbLinear)`；否则回退 `(preferred_format, Auto)`（标准 sRGB）。
pub fn choose_surface_config(
    hdr_enabled: bool,
    preferred_format: wgpu::TextureFormat,
    caps: &wgpu::SurfaceCapabilities,
) -> (wgpu::TextureFormat, wgpu::SurfaceColorSpace) {
    if hdr_enabled && HdrConfig::hdr_capable(caps) {
        (HDR_SURFACE_FORMAT, HDR_SURFACE_COLOR_SPACE)
    } else {
        (preferred_format, wgpu::SurfaceColorSpace::Auto)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps_with(color_spaces: wgpu::SurfaceColorSpaces) -> wgpu::SurfaceCapabilities {
        wgpu::SurfaceCapabilities {
            formats: vec![wgpu::TextureFormat::Bgra8UnormSrgb],
            format_capabilities: vec![wgpu::SurfaceFormatCapabilities {
                format: HDR_SURFACE_FORMAT,
                color_spaces,
            }],
            present_modes: vec![wgpu::PresentMode::Fifo],
            alpha_modes: vec![wgpu::CompositeAlphaMode::Opaque],
            usages: wgpu::TextureUsages::RENDER_ATTACHMENT,
        }
    }

    #[test]
    fn default_config_is_sdr_with_unit_multiplier() {
        let config = HdrConfig::default();
        assert!(!config.hdr_enabled);
        assert!(!config.requires_scrgb());
        assert_eq!(config.sdr_white_level, 1.0);
        assert_eq!(config.max_luminance_nits, SDR_WHITE_NITS);
        assert_eq!(HdrConfig::sdr(), config);
    }

    #[test]
    fn hdr_config_clamps_invalid_numbers() {
        let config = HdrConfig::hdr(f32::NAN, f32::NAN);
        assert!(config.hdr_enabled);
        assert_eq!(config.sdr_white_level, 1.0);
        assert_eq!(config.max_luminance_nits, SDR_WHITE_NITS);

        let config = HdrConfig::hdr(100.0, 1000.0);
        assert_eq!(config.sdr_white_level, 20.0);
        assert_eq!(config.max_luminance_nits, 1000.0);
    }

    #[test]
    fn non_hdr_display_falls_back_to_sdr_multiplier() {
        let config = HdrConfig::from_display(false, 3.0, 1000.0);
        assert!(!config.hdr_enabled);
        assert_eq!(config.sdr_white_level, 1.0);

        let config = HdrConfig::from_display(true, 2.5, 1000.0);
        assert!(config.hdr_enabled);
        assert!((config.sdr_white_level - 2.5).abs() < f32::EPSILON);
        assert_eq!(config.max_luminance_nits, 1000.0);
    }

    #[test]
    fn white_level_only_moves_in_hdr_mode() {
        let sdr = HdrConfig::sdr().with_white_level(3.0);
        assert_eq!(sdr.sdr_white_level, 1.0);
        let hdr = HdrConfig::hdr(2.0, 800.0).with_white_level(3.5);
        assert!((hdr.sdr_white_level - 3.5).abs() < f32::EPSILON);
        assert_eq!(hdr.max_luminance_nits, 800.0);
    }

    #[test]
    fn chooses_scrgb_only_when_supported_and_requested() {
        let capable = caps_with(wgpu::SurfaceColorSpaces::EXTENDED_SRGB_LINEAR);
        let sdr_only = caps_with(wgpu::SurfaceColorSpaces::SRGB);
        let preferred = wgpu::TextureFormat::Bgra8UnormSrgb;

        assert_eq!(
            choose_surface_config(true, preferred, &capable),
            (
                HDR_SURFACE_FORMAT,
                wgpu::SurfaceColorSpace::ExtendedSrgbLinear
            )
        );
        // 显示器未开 HDR：即使 surface 支持也回退 SDR。
        assert_eq!(
            choose_surface_config(false, preferred, &capable),
            (preferred, wgpu::SurfaceColorSpace::Auto)
        );
        // surface 不支持 scRGB：回退 SDR。
        assert_eq!(
            choose_surface_config(true, preferred, &sdr_only),
            (preferred, wgpu::SurfaceColorSpace::Auto)
        );
        assert!(HdrConfig::hdr_capable(&capable));
        assert!(!HdrConfig::hdr_capable(&sdr_only));
    }
}
