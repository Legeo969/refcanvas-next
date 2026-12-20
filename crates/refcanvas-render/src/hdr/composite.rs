//! egui 叠加层的 HDR 合成（M3-T2）。
//!
//! `egui-wgpu` 对非 sRGB 目标（`Rgba16Float`）走 gamma 编码着色器，直接画到 scRGB 线性
//! 交换链会偏亮。因此 HDR 模式下先把 egui 画进 `Rgba8UnormSrgb` 离屏纹理（硬件完成
//! sRGB 编码 / 采样时自动解码回线性），再用本模块的全屏合成 Pass 乘以 `sdr_white_level`
//! 后以预乘 alpha 混合叠加到 scRGB 交换链。

use crate::shaders::COMPOSITE_SHADER_WGSL;

/// egui 离屏目标格式（sRGB，保证 `egui-wgpu` 使用线性输出着色器）。
pub const EGUI_OFFSCREEN_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// egui 离屏合成器。
pub struct EguiComposite {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    sampler: wgpu::Sampler,
    bind_group: Option<wgpu::BindGroup>,
    offscreen: Option<wgpu::Texture>,
    offscreen_view: Option<wgpu::TextureView>,
    size: [u32; 2],
    white_level: f32,
}

impl EguiComposite {
    /// 创建合成器（目标格式为 scRGB 交换链格式）。
    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("refcanvas-egui-composite-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("refcanvas-egui-composite-globals"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("refcanvas-egui-composite-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("refcanvas-composite-shader"),
            source: wgpu::ShaderSource::Wgsl(COMPOSITE_SHADER_WGSL.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("refcanvas-composite-pipeline-layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("refcanvas-composite-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    // egui 输出预乘 alpha，按预乘方式叠加到画布之上。
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            layout,
            pipeline,
            uniform,
            sampler,
            bind_group: None,
            offscreen: None,
            offscreen_view: None,
            size: [0, 0],
            white_level: 1.0,
        }
    }

    /// 设置 SDR 白点倍率（合成时乘到 egui 输出上）。
    pub fn set_white_level(&mut self, white_level: f32) {
        self.white_level = if white_level.is_finite() {
            white_level.clamp(0.5, 20.0)
        } else {
            1.0
        };
    }

    /// 当前白点倍率。
    pub fn white_level(&self) -> f32 {
        self.white_level
    }

    /// 确保离屏目标尺寸并返回其视图（egui 画到这里）。
    pub fn offscreen_view(&mut self, device: &wgpu::Device, size: [u32; 2]) -> &wgpu::TextureView {
        let size = [size[0].max(1), size[1].max(1)];
        if self.size != size || self.offscreen_view.is_none() {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("refcanvas-egui-offscreen"),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: EGUI_OFFSCREEN_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("refcanvas-egui-composite-bind-group"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            self.offscreen = Some(texture);
            self.offscreen_view = Some(view);
            self.bind_group = Some(bind_group);
            self.size = size;
        }
        self.offscreen_view
            .as_ref()
            .expect("offscreen view is created above")
    }

    /// 把离屏 egui 结果按 `sdr_white_level` 合成到目标视图。
    pub fn composite(
        &mut self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
    ) {
        let Some(bind_group) = self.bind_group.as_ref() else {
            return;
        };
        let globals: [f32; 4] = [self.white_level, 0.0, 0.0, 0.0];
        queue.write_buffer(&self.uniform, 0, bytemuck::cast_slice(&globals));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("refcanvas-egui-composite-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// 当前离屏目标尺寸。
    pub fn size(&self) -> [u32; 2] {
        self.size
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn white_level_is_clamped_and_finite() {
        // 无 GPU 时也能验证倍率夹紧逻辑（构造函数需要 device，这里只测纯计算部分）。
        let clamp = |value: f32| {
            if value.is_finite() {
                value.clamp(0.5, 20.0)
            } else {
                1.0
            }
        };
        assert_eq!(clamp(2.5), 2.5);
        assert_eq!(clamp(f32::NAN), 1.0);
        assert_eq!(clamp(0.0), 0.5);
        assert_eq!(clamp(100.0), 20.0);
        assert_eq!(EGUI_OFFSCREEN_FORMAT, wgpu::TextureFormat::Rgba8UnormSrgb);
    }
}
