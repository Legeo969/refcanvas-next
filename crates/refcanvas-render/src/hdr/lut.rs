//! GPU 3D LUT：把 33³ / 65³ LUT 上传为 `TextureDimension::D3` 的 `Rgba16Float` 纹理，
//! 并以硬件 `FilterMode::Linear` 做三线性插值（M3-T5）。

use refcanvas_color::LutVolume;

/// 3D LUT 使用的 bind group 索引（group 1）。
pub const LUT_BIND_GROUP_INDEX: u32 = 1;

/// 创建 3D LUT 的绑定布局（group 1：`texture_3d` + 线性采样器）。
pub fn lut_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("refcanvas-lut-layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    multisampled: false,
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D3,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    })
}

/// f32 -> 半精度位模式（与 `refcanvas-media::hdr_decode::f32_to_f16_bits` 同算法）。
pub fn f32_to_f16_bits(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xFF) as i32;
    let mantissa = bits & 0x007F_FFFF;
    if exponent == 0xFF {
        let payload = if mantissa != 0 { 0x0200 } else { 0 };
        return sign | 0x7C00 | payload;
    }
    let half_exp = exponent - 127 + 15;
    if half_exp >= 0x1F {
        return sign | 0x7C00;
    }
    if half_exp <= 0 {
        if half_exp < -10 {
            return sign;
        }
        let mantissa = mantissa | 0x0080_0000;
        let shift = (14 - half_exp) as u32;
        return sign | ((mantissa >> shift) as u16);
    }
    sign | ((half_exp as u16) << 10) | ((mantissa >> 13) as u16)
}

/// 把 LUT 体数据编码为 RGBA16F 字节流（体素 `(r, g, b)` 写入 `(x = r, y = g, z = b)`）。
pub fn lut_volume_to_rgba16f_bytes(volume: &LutVolume) -> Vec<u8> {
    let mut out = Vec::with_capacity(volume.len() * 8);
    for value in volume.data() {
        for channel in value {
            out.extend_from_slice(&f32_to_f16_bits(*channel).to_le_bytes());
        }
        out.extend_from_slice(&f32_to_f16_bits(1.0).to_le_bytes());
    }
    out
}

/// 归一化采样坐标：`rgb * (size - 1) / size + 0.5 / size`（命中体素中心，交给硬件三线性插值）。
pub fn lut_texel_coord(value: f32, size: u32) -> f32 {
    let size = size.max(2) as f32;
    let clamped = value.clamp(0.0, 1.0);
    clamped * (size - 1.0) / size + 0.5 / size
}

/// GPU 3D LUT 纹理与绑定。
pub struct GpuLut {
    layout: wgpu::BindGroupLayout,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    bind_group: wgpu::BindGroup,
    size: u32,
}

impl GpuLut {
    /// 创建 2×2×2 的单位 LUT（无仿色时占位，保证着色器始终有绑定）。
    pub fn identity(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
    ) -> Self {
        let volume = LutVolume::identity(2);
        Self::new(device, queue, layout, &volume)
    }

    /// 上传指定 LUT 体数据。
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        volume: &LutVolume,
    ) -> Self {
        let (texture, view) = create_lut_texture(device, volume.size());
        let sampler = create_lut_sampler(device);
        let bind_group = create_lut_bind_group(device, layout, &view, &sampler);
        let lut = Self {
            layout: layout.clone(),
            texture,
            view,
            sampler,
            bind_group,
            size: volume.size(),
        };
        lut.write(queue, volume);
        lut
    }

    /// 替换当前 LUT（尺寸变化时重建纹理与绑定）。
    pub fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, volume: &LutVolume) {
        if self.size != volume.size() {
            let (texture, view) = create_lut_texture(device, volume.size());
            self.texture = texture;
            self.view = view;
            self.size = volume.size();
            self.bind_group =
                create_lut_bind_group(device, &self.layout, &self.view, &self.sampler);
        }
        self.write(queue, volume);
    }

    /// 当前 LUT 边长（`2` 表示占位单位 LUT）。
    pub fn size(&self) -> u32 {
        self.size
    }

    /// 绑定到 `@group(1)` 的 bind group。
    pub fn bind_group(&self) -> &wgpu::BindGroup {
        &self.bind_group
    }

    fn write(&self, queue: &wgpu::Queue, volume: &LutVolume) {
        let size = volume.size();
        let bytes = lut_volume_to_rgba16f_bytes(volume);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size * 8),
                rows_per_image: Some(size),
            },
            wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: size,
            },
        );
    }
}

fn create_lut_texture(device: &wgpu::Device, size: u32) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("refcanvas-lut-3d"),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: size,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some("refcanvas-lut-3d-view"),
        dimension: Some(wgpu::TextureViewDimension::D3),
        ..Default::default()
    });
    (texture, view)
}

fn create_lut_sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("refcanvas-lut-sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    })
}

fn create_lut_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("refcanvas-lut-bind-group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f16_bits_match_known_values() {
        assert_eq!(f32_to_f16_bits(0.0), 0x0000);
        assert_eq!(f32_to_f16_bits(1.0), 0x3C00);
        assert_eq!(f32_to_f16_bits(4.0), 0x4400);
        assert_eq!(f32_to_f16_bits(-2.0), 0xC000);
        assert_eq!(f32_to_f16_bits(1.0e6), 0x7C00);
    }

    #[test]
    fn lut_bytes_layout_is_rgb16f_with_alpha_one() {
        let lut = LutVolume::filled(2, |r, g, b| [r, g, b]).expect("2 point lut");
        let bytes = lut_volume_to_rgba16f_bytes(&lut);
        assert_eq!(bytes.len(), 8 * 8);
        // 第 0 个体素 = (r,g,b) = (0,0,0)，alpha = 1.0 (0x3C00)。
        let alpha = u16::from_le_bytes([bytes[6], bytes[7]]);
        assert_eq!(alpha, 0x3C00);
        // 索引 1 的体素是 b=1（R 最慢、B 最快），蓝色通道为 1.0。
        let blue = u16::from_le_bytes([bytes[8 + 4], bytes[8 + 5]]);
        assert_eq!(blue, 0x3C00);
    }

    #[test]
    fn texel_coord_hits_voxel_centers() {
        // 33 点 LUT：0 -> 体素 0 中心，1 -> 体素 32 中心。
        let first = lut_texel_coord(0.0, 33);
        assert!((first - 0.5 / 33.0).abs() < 1.0e-6);
        let last = lut_texel_coord(1.0, 33);
        assert!((last - (32.0 + 0.5) / 33.0).abs() < 1.0e-6);
        // 越界输入被夹紧。
        assert!((lut_texel_coord(-3.0, 33) - first).abs() < 1.0e-6);
        assert!((lut_texel_coord(9.0, 33) - last).abs() < 1.0e-6);
    }
}
