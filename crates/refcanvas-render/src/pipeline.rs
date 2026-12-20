//! 2D 实例化 Quad 渲染管线：棋盘格背景 + 实例化纹理 Quad（含 3D LUT 仿色与 HDR 参数）。

use bytemuck::{Pod, Zeroable};

use crate::lod::TextureKey;

/// 全局 uniform（与 WGSL `Globals` 布局一致，16 字节对齐，共 64 字节）。
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct GlobalsUniform {
    /// 视口尺寸（物理像素），偏移 0。
    pub viewport: [f32; 2],
    /// 相机缩放（世界 -> 物理像素），偏移 8。
    pub zoom: f32,
    /// 对齐填充，偏移 12。
    pub _pad0: f32,
    /// 视口中心对应的世界坐标，偏移 16。
    pub pan: [f32; 2],
    /// 对齐填充，偏移 24。
    pub _pad1: f32,
    /// 对齐填充，偏移 28。
    pub _pad2: f32,
    /// SDR 内容白点倍率（`sdr_white_nits / 80`），偏移 32。
    pub sdr_white_level: f32,
    /// 曝光倍率 `2^EV`，偏移 36。
    pub exposure_scale: f32,
    /// 显示 Gamma，偏移 40。
    pub gamma: f32,
    /// 色调映射模式（0 线性 / 1 ACES / 2 Reinhard），偏移 44。
    pub tonemap_mode: f32,
    /// `1.0` = scRGB 线性输出（不夹紧），偏移 48。
    pub hdr_output: f32,
    /// 3D LUT 边长，偏移 52。
    pub lut_size: f32,
    /// `> 0.5` 时启用画布全局灰度查看，偏移 56。
    pub grayscale: f32,
    /// `> 0.5` 时显示画布背景世界点阵，偏移 60。
    pub show_grid_dots: f32,
}

impl Default for GlobalsUniform {
    fn default() -> Self {
        Self {
            viewport: [0.0, 0.0],
            zoom: 1.0,
            _pad0: 0.0,
            pan: [0.0, 0.0],
            _pad1: 0.0,
            _pad2: 0.0,
            sdr_white_level: 1.0,
            exposure_scale: 1.0,
            gamma: 1.0,
            tonemap_mode: 0.0,
            hdr_output: 0.0,
            lut_size: 2.0,
            grayscale: 0.0,
            show_grid_dots: 1.0,
        }
    }
}

/// 单个 Quad 实例（与 WGSL `QuadInstance` 布局一致，共 64 字节）。
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct QuadInstance {
    /// 条目中心（世界坐标），偏移 0。
    pub position: [f32; 2],
    /// 旋转角（弧度），偏移 8。
    pub rotation: f32,
    /// 世界空间缩放，偏移 12。
    pub scale: [f32; 2],
    /// 裁切 UV `[u0, v0, u1, v1]`，偏移 20。
    pub crop_uv: [f32; 4],
    /// 纹理尺寸（像素），偏移 36。
    pub tex_size: [f32; 2],
    /// 透明度，偏移 44。
    pub opacity: f32,
    /// 仿色强度 `0..1`，偏移 48。
    pub lut_strength: f32,
    /// 分屏线（物理像素 x，`< 0` 表示不分屏），偏移 52。
    pub split_x: f32,
    /// `1.0` = 启用 LUT，偏移 56。
    pub lut_enabled: f32,
    /// `1.0` = 纹理为 RGBA16F 线性 HDR 数据，偏移 60。
    pub hdr_source: f32,
}

/// 构建单个 Quad 实例的参数。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QuadParams {
    /// 条目中心（世界坐标）。
    pub position: [f32; 2],
    /// 旋转角（弧度）。
    pub rotation: f32,
    /// 世界空间缩放。
    pub scale: [f32; 2],
    /// 裁切 UV `[u0, v0, u1, v1]`。
    pub crop_uv: [f32; 4],
    /// 纹理尺寸（像素）。
    pub tex_size: [f32; 2],
    /// 透明度。
    pub opacity: f32,
    /// 仿色强度 `0..1`。
    pub lut_strength: f32,
    /// 分屏线（物理像素 x）；`None` 表示不分屏。
    pub split_x: Option<f32>,
    /// 是否启用仿色 LUT。
    pub lut_enabled: bool,
    /// 纹理是否为 HDR 线性数据。
    pub hdr_source: bool,
}

impl Default for QuadParams {
    fn default() -> Self {
        Self {
            position: [0.0, 0.0],
            rotation: 0.0,
            scale: [1.0, 1.0],
            crop_uv: [0.0, 0.0, 1.0, 1.0],
            tex_size: [1.0, 1.0],
            opacity: 1.0,
            lut_strength: 0.0,
            split_x: None,
            lut_enabled: false,
            hdr_source: false,
        }
    }
}

/// CPU 侧渲染条目：实例数据 + 纹理键。
#[derive(Debug, Clone, Copy)]
pub struct QuadDraw {
    /// 实例数据。
    pub instance: QuadInstance,
    /// 纹理键。
    pub texture: TextureKey,
}

/// 把条目参数与纹理尺寸组装为 [`QuadDraw`]。
pub fn make_quad(params: QuadParams, texture: TextureKey) -> QuadDraw {
    QuadDraw {
        instance: QuadInstance {
            position: params.position,
            rotation: params.rotation,
            scale: params.scale,
            crop_uv: params.crop_uv,
            tex_size: params.tex_size,
            opacity: params.opacity,
            lut_strength: params.lut_strength.clamp(0.0, 1.0),
            split_x: params.split_x.unwrap_or(-1.0),
            lut_enabled: if params.lut_enabled { 1.0 } else { 0.0 },
            hdr_source: if params.hdr_source { 1.0 } else { 0.0 },
        },
        texture,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globals_uniform_layout_matches_wgsl() {
        // WGSL: viewport@0, zoom@8, _pad0@12, pan@16, _pad1@24, _pad2@28,
        //       sdr_white_level@32, exposure_scale@36, gamma@40, tonemap_mode@44,
        //       hdr_output@48, lut_size@52, grayscale@56, show_grid_dots@60 -> 64 字节。
        assert_eq!(std::mem::size_of::<GlobalsUniform>(), 64);
        assert_eq!(std::mem::offset_of!(GlobalsUniform, grayscale), 56);
        assert_eq!(std::mem::offset_of!(GlobalsUniform, show_grid_dots), 60);
        let value = GlobalsUniform {
            viewport: [1.0, 2.0],
            zoom: 3.0,
            _pad0: 0.0,
            pan: [4.0, 5.0],
            _pad1: 0.0,
            _pad2: 0.0,
            sdr_white_level: 2.5,
            exposure_scale: 4.0,
            gamma: 1.5,
            tonemap_mode: 1.0,
            hdr_output: 1.0,
            lut_size: 33.0,
            grayscale: 1.0,
            show_grid_dots: 0.0,
        };
        let bytes = bytemuck::bytes_of(&value);
        assert_eq!(
            &bytes[0..8],
            &[1.0f32.to_le_bytes(), 2.0f32.to_le_bytes()].concat()[..]
        );
        assert_eq!(
            &bytes[16..24],
            &[4.0f32.to_le_bytes(), 5.0f32.to_le_bytes()].concat()[..]
        );
        assert_eq!(&bytes[32..36], &2.5f32.to_le_bytes());
        assert_eq!(&bytes[36..40], &4.0f32.to_le_bytes());
        assert_eq!(&bytes[52..56], &33.0f32.to_le_bytes());
        assert_eq!(&bytes[56..60], &1.0f32.to_le_bytes());
        assert_eq!(&bytes[60..64], &0.0f32.to_le_bytes());

        let defaults = GlobalsUniform::default();
        assert_eq!(defaults.grayscale, 0.0);
        assert_eq!(defaults.show_grid_dots, 1.0);
    }

    #[test]
    fn quad_instance_layout_matches_wgsl_locations() {
        // 2 + 1 + 2 + 4 + 2 + 1 + 1 + 1 + 1 + 1 = 16 个 f32 = 64 字节。
        assert_eq!(std::mem::size_of::<QuadInstance>(), 16 * 4);
        assert_eq!(std::mem::align_of::<QuadInstance>(), 4);
    }

    #[test]
    fn make_quad_keeps_crop_texture_and_lut_flags() {
        let key = TextureKey::Full {
            asset: refcanvas_core::AssetId(3),
        };
        let draw = make_quad(
            QuadParams {
                position: [10.0, 20.0],
                rotation: 0.5,
                scale: [2.0, 2.0],
                crop_uv: [0.0, 0.0, 1.0, 1.0],
                tex_size: [100.0, 50.0],
                opacity: 0.8,
                lut_strength: 0.6,
                split_x: Some(320.0),
                lut_enabled: true,
                hdr_source: true,
            },
            key,
        );
        assert_eq!(draw.texture, key);
        assert_eq!(draw.instance.crop_uv, [0.0, 0.0, 1.0, 1.0]);
        assert!((draw.instance.opacity - 0.8).abs() < f32::EPSILON);
        assert!((draw.instance.lut_strength - 0.6).abs() < f32::EPSILON);
        assert!((draw.instance.split_x - 320.0).abs() < f32::EPSILON);
        assert_eq!(draw.instance.lut_enabled, 1.0);
        assert_eq!(draw.instance.hdr_source, 1.0);
    }

    #[test]
    fn make_quad_defaults_disable_lut_and_split() {
        let key = TextureKey::Full {
            asset: refcanvas_core::AssetId(9),
        };
        let draw = make_quad(QuadParams::default(), key);
        assert_eq!(draw.instance.lut_enabled, 0.0);
        assert_eq!(draw.instance.hdr_source, 0.0);
        assert!(draw.instance.split_x < 0.0, "未分屏时 split_x 必须为负");
        assert_eq!(draw.instance.lut_strength, 0.0);
    }
}
